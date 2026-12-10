//! # sotun-backup
//!
//! A logical backup of one schema (in Sotun: one workspace) as NDJSON. It needs only a database
//! connection, so any app can call it inside its own transaction, with its own tenant scope.
//!
//! The first line is a header `{"format":"sotun-backup/1","tables":[...]}`; every other line is
//! `{"table":"name","row":{...}}`. Rows are rendered by PostgreSQL (`to_jsonb`), so numbers keep
//! every digit, and all tables are read by one statement, so the backup is one snapshot. The connection's row-level security applies: only rows the caller can see are
//! written.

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
