//! # sotun-backup
//!
//! A logical backup of one schema (in Sotun: one workspace) as NDJSON. It needs only a database
//! connection, so any app can call it inside its own transaction, with its own tenant scope.
//!
//! The first line is a header `{"format":"sotun-backup/1","tables":[...]}`; every other line is
//! `{"table":"name","row":{...}}`. Rows are rendered by PostgreSQL (`to_jsonb`), so numbers keep
//! every digit, and all tables are read by one statement, so the backup is one snapshot. The connection's row-level security applies: only rows the caller can see are
//! written.
//!
//! [`import_schema`] puts such a file back, replacing what the schema holds.

pub mod crypt;
pub mod keep;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::value::RawValue;
use sqlx::{AssertSqlSafe, PgConnection, Row};

/// Value of `format` in the header line.
pub const FORMAT: &str = "sotun-backup/1";

/// A finished backup.
#[derive(Debug, Clone)]
pub struct Backup {
    /// Header line plus one line per row, each ending with `\n`.
    pub ndjson: String,
    pub tables: usize,
    pub rows: usize,
}

fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn qualified(schema: &str, table: &str) -> String {
    format!("{}.{}", ident(schema), ident(table))
}

/// Dump every base table of `schema`, tables in name order.
pub async fn export_schema(conn: &mut PgConnection, schema: &str) -> sqlx::Result<Backup> {
    let tables: Vec<String> = sqlx::query(
        "select table_name::text from information_schema.tables \
         where table_schema = $1 and table_type = 'BASE TABLE' order by table_name",
    )
    .bind(schema)
    .fetch_all(&mut *conn)
    .await?
    .iter()
    .map(|r| r.try_get(0))
    .collect::<sqlx::Result<_>>()?;

    let mut ndjson = serde_json::json!({ "format": FORMAT, "tables": tables }).to_string();
    ndjson.push('\n');
    // One statement for all tables: it reads one snapshot, so a backup taken while people work is
    // consistent without asking the caller for a stricter isolation level.
    let selects: Vec<String> = tables
        .iter()
        .enumerate()
        .map(|(i, table)| {
            let name = serde_json::Value::from(table.as_str()).to_string();
            format!(
                "select {i} as n, {} as name, to_jsonb(t)::text as row from {}.{} t",
                literal(&name),
                ident(schema),
                ident(table)
            )
        })
        .collect();
    let mut rows = 0;
    if !selects.is_empty() {
        let sql = format!("{} order by n", selects.join(" union all "));
        for r in sqlx::query(AssertSqlSafe(sql))
            .fetch_all(&mut *conn)
            .await?
        {
            let name: String = r.try_get(1)?;
            let json: String = r.try_get(2)?;
            ndjson.push_str(&format!("{{\"table\":{name},\"row\":{json}}}\n"));
            rows += 1;
        }
    }
    Ok(Backup {
        ndjson,
        tables: tables.len(),
        rows,
    })
}

/// Why a backup could not be restored. Nothing is changed when the caller rolls back.
#[derive(Debug)]
pub enum RestoreError {
    /// The file is not a backup that fits this schema; the text says why.
    Invalid(String),
    Db(sqlx::Error),
}

impl std::fmt::Display for RestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(why) => write!(f, "not a usable backup: {why}"),
            Self::Db(e) => write!(f, "restore failed: {e}"),
        }
    }
}

impl std::error::Error for RestoreError {}

impl From<sqlx::Error> for RestoreError {
    fn from(e: sqlx::Error) -> Self {
        Self::Db(e)
    }
}

/// What a restore wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restored {
    pub tables: usize,
    pub rows: usize,
}

type Fields = HashMap<String, Box<RawValue>>;

fn invalid(why: impl Into<String>) -> RestoreError {
    RestoreError::Invalid(why.into())
}

/// Rows of the file by table, each row as its original text (numbers keep every digit).
fn parse(ndjson: &str) -> Result<BTreeMap<String, Vec<Box<RawValue>>>, RestoreError> {
    let mut lines = ndjson.lines().filter(|l| !l.trim().is_empty());
    let header: serde_json::Value = lines
        .next()
        .and_then(|l| serde_json::from_str(l).ok())
        .ok_or_else(|| invalid("no header line"))?;
    if header["format"] != FORMAT {
        return Err(invalid(format!("the format is not {FORMAT}")));
    }
    let mut tables: BTreeMap<String, Vec<Box<RawValue>>> = header["tables"]
        .as_array()
        .ok_or_else(|| invalid("the header lists no tables"))?
        .iter()
        .filter_map(|t| t.as_str())
        .map(|t| (t.to_string(), Vec::new()))
        .collect();
    for (n, line) in lines.enumerate() {
        let bad = || invalid(format!("line {} is damaged", n + 2));
        let mut fields: Fields = serde_json::from_str(line).map_err(|_| bad())?;
        let table: String = fields
            .get("table")
            .and_then(|t| serde_json::from_str(t.get()).ok())
            .ok_or_else(bad)?;
        let row = fields.remove("row").ok_or_else(bad)?;
        tables.get_mut(&table).ok_or_else(bad)?.push(row);
    }
    Ok(tables)
}

/// A foreign key column of a table in the schema, pointing at another table of the schema.
struct Link {
    table: String,
    column: String,
    target: String,
    nullable: bool,
}

/// Parents before children. Nullable columns that close a cycle are added to `later`: they are
/// filled in after every row exists.
fn order(
    tables: &[String],
    links: &[Link],
    later: &mut BTreeSet<(String, String)>,
) -> Result<Vec<String>, RestoreError> {
    let mut left: Vec<&String> = tables.iter().collect();
    let mut done: Vec<String> = Vec::new();
    while !left.is_empty() {
        let blocks = |t: &String| {
            links
                .iter()
                .filter(|l| &l.table == t && l.target != l.table && left.contains(&&l.target))
                .collect::<Vec<_>>()
        };
        let free = left.iter().position(|t| blocks(t).is_empty());
        let next = match free {
            Some(i) => i,
            None => left
                .iter()
                .position(|t| blocks(t).iter().all(|l| l.nullable))
                .ok_or_else(|| invalid("tables depend on each other and cannot be ordered"))?,
        };
        for l in blocks(left[next]) {
            later.insert((l.table.clone(), l.column.clone()));
        }
        done.push(left.remove(next).clone());
    }
    Ok(done)
}

/// Replace the rows of `schema` with the rows of a backup made by [`export_schema`].
///
/// Every table the connection may insert into and delete from is emptied, then filled from the
/// file; tables it may only read are left alone. `overrides` is merged into every row (for
/// example the current `tenant_id`, so a backup can move to another workspace). Row-level
/// security applies. Call it inside a transaction and roll back on error: it does not open one.
pub async fn import_schema(
    conn: &mut PgConnection,
    schema: &str,
    ndjson: &str,
    overrides: &serde_json::Value,
) -> Result<Restored, RestoreError> {
    let mut data = parse(ndjson)?;
    let known: Vec<(String, bool)> = sqlx::query(
        "select c.relname::text, has_table_privilege(c.oid, 'INSERT') \
             and has_table_privilege(c.oid, 'DELETE') \
         from pg_class c join pg_namespace n on n.oid = c.relnamespace \
         where n.nspname = $1 and c.relkind = 'r' order by c.relname",
    )
    .bind(schema)
    .fetch_all(&mut *conn)
    .await?
    .iter()
    .map(|r| Ok((r.try_get(0)?, r.try_get(1)?)))
    .collect::<sqlx::Result<_>>()?;
    for (table, rows) in &data {
        if !rows.is_empty() && !known.iter().any(|(t, _)| t == table) {
            return Err(invalid(format!("this workspace has no table `{table}`")));
        }
    }
    let tables: Vec<String> = known.into_iter().filter(|k| k.1).map(|k| k.0).collect();
    let links: Vec<Link> = sqlx::query(
        "select c.relname::text, a.attname::text, p.relname::text, not a.attnotnull \
         from pg_constraint k \
         join pg_class c on c.oid = k.conrelid join pg_namespace n on n.oid = c.relnamespace \
         join pg_class p on p.oid = k.confrelid join pg_namespace m on m.oid = p.relnamespace \
         join pg_attribute a on a.attrelid = c.oid and a.attnum = any(k.conkey) \
         where k.contype = 'f' and n.nspname = $1 and m.nspname = $1",
    )
    .bind(schema)
    .fetch_all(&mut *conn)
    .await?
    .iter()
    .map(|r| {
        Ok(Link {
            table: r.try_get(0)?,
            column: r.try_get(1)?,
            target: r.try_get(2)?,
            nullable: r.try_get(3)?,
        })
    })
    .collect::<sqlx::Result<_>>()?;

    let mut later = BTreeSet::new();
    let ordered = order(&tables, &links, &mut later)?;

    // Empty the references that would stop a delete (cycles and rows pointing at their own table).
    let own = links
        .iter()
        .filter(|l| l.target == l.table && l.nullable && tables.contains(&l.table))
        .map(|l| (l.table.clone(), l.column.clone()));
    for (table, column) in later.iter().cloned().chain(own) {
        let (t, c) = (qualified(schema, &table), ident(&column));
        let sql = format!("update {t} set {c} = null where {c} is not null");
        sqlx::query(AssertSqlSafe(sql)).execute(&mut *conn).await?;
    }
    for table in ordered.iter().rev() {
        let sql = format!("delete from {}", qualified(schema, table));
        sqlx::query(AssertSqlSafe(sql)).execute(&mut *conn).await?;
    }

    let overrides = overrides.to_string();
    let mut written = Restored { tables: 0, rows: 0 };
    let mut pending = Vec::new();
    for table in &ordered {
        let Some(rows) = data.remove(table).filter(|r| !r.is_empty()) else {
            continue;
        };
        let columns: Vec<String> = sqlx::query(
            "select column_name::text from information_schema.columns \
             where table_schema = $1 and table_name = $2 order by ordinal_position",
        )
        .bind(schema)
        .bind(table)
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .map(|r| r.try_get(0))
        .collect::<sqlx::Result<_>>()?;
        // Columns the file does not carry keep their defaults; data without a column is refused.
        let first: Fields = serde_json::from_str(rows[0].get())
            .map_err(|_| invalid(format!("a row of `{table}` is not an object")))?;
        if let Some(extra) = first
            .iter()
            .find(|(k, v)| !columns.contains(k) && v.get() != "null")
        {
            return Err(invalid(format!("`{table}` has no column `{}`", extra.0)));
        }
        let used: Vec<&String> = columns.iter().filter(|c| first.contains_key(*c)).collect();
        let wait: Vec<&String> = used
            .iter()
            .copied()
            .filter(|c| later.contains(&(table.clone(), (*c).clone())))
            .collect();
        let list = used.iter().map(|c| ident(c)).collect::<Vec<_>>().join(", ");
        let values = used
            .iter()
            .map(|c| {
                if wait.contains(c) {
                    "null".to_string()
                } else {
                    ident(c)
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let t = qualified(schema, table);
        let array = format!(
            "[{}]",
            rows.iter().map(|r| r.get()).collect::<Vec<_>>().join(",")
        );
        let source = format!(
            "jsonb_populate_recordset(null::{t}, \
             (select jsonb_agg(e || $2::jsonb) from jsonb_array_elements($1::jsonb) e))"
        );
        let sql = format!("insert into {t} ({list}) select {values} from {source}");
        let done = sqlx::query(AssertSqlSafe(sql))
            .bind(&array)
            .bind(&overrides)
            .execute(&mut *conn)
            .await?;
        written.tables += 1;
        written.rows += usize::try_from(done.rows_affected()).unwrap_or(usize::MAX);
        if !wait.is_empty() {
            let set = wait
                .iter()
                .map(|c| format!("{c} = s.{c}", c = ident(c)))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!("update {t} set {set} from {source} s where {t}.\"id\" = s.\"id\"");
            pending.push((sql, array));
        }
    }
    for (sql, array) in pending {
        sqlx::query(AssertSqlSafe(sql))
            .bind(array)
            .bind(&overrides)
            .execute(&mut *conn)
            .await?;
    }
    Ok(written)
}
