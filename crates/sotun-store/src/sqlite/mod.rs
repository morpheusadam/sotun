//! SQLite edition of the record store (M8): the same [`RecordStore`] contract on a single file (or
//! memory), for local and desktop apps that should run with no database server.
//!
//! How it differs from the Postgres edition, and why:
//!
//! - **One file, a `tenant_id` column on every table** instead of a schema per tenant and RLS.
//!   Every statement carries `tenant_id = ?`, built here and nowhere else. A file per tenant would
//!   make cross-tenant bugs impossible, but then a "workspace" could not be created without
//!   creating a file, `tenants()` could not list them, and the job scheduler would have to open N
//!   databases. Decision D-M8-sqlite-1.
//! - **Text-shaped storage** (`ddl`): uuids, dates and instants are fixed-width text, booleans are
//!   0/1, decimals and money are exact decimal text compared with the `sx_dec` collation, so
//!   ordering and `=` are exact and nothing ever goes through a float.
//! - **Writes are serialised** by an in-process gate and `begin immediate`; reads run in a
//!   deferred transaction (a snapshot under WAL).
//! - Reports (`aggregate`) group and sum in Rust over the filtered rows, with exact decimals.
//! - Parent links, roll-ups and `ref_where` (`link`) follow the Postgres rules inside the same
//!   write transaction; roll-up totals are added up in Rust with exact decimals (D-M8-INT-2).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sotun_model::util::suggest;
use sotun_model::{AppDef, FieldType, ModelDef, system_column_type};
use sotun_types::{Error, FieldError, Principal, Result};
use sqlx::error::ErrorKind;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow};
use sqlx::{AssertSqlSafe, Row, SqliteConnection, SqlitePool};
use tokio::sync::{Mutex, OnceCell};
use uuid::Uuid;

use crate::aggregate::{AggregateResult, AggregateSpec};
use crate::catalog::{Catalog, ModelRef, Target, column_info};
use crate::coerce::{Prepared, prepare};
use crate::ddl::Plan;
use crate::names::{hash8, join_table, obj_name_is, q};
use crate::sql::{SYSTEM_COLUMNS, SortKey};
use crate::{Access, DEFAULT_LIMIT, MAX_LIMIT, Page, Query, Record, RecordStore};

/// Binds a list of [`Val`]s, in order, onto a query. A macro, so the query type is never named.
macro_rules! bound {
    ($sql:expr, $vals:expr) => {{
        let mut qy = ::sqlx::query(::sqlx::AssertSqlSafe($sql));
        for v in $vals.iter() {
            qy = match v {
                $crate::sqlite::filter::Val::Null => qy.bind(None::<String>),
                $crate::sqlite::filter::Val::Text(s) => qy.bind(s.clone()),
                $crate::sqlite::filter::Val::Int(i) => qy.bind(*i),
            };
        }
        qy
    }};
}

mod aggregate;
mod ddl;
mod filter;
mod link;

use filter::{Compiler, Val, dec_cmp, fmt_dec, keyset, now_instant, to_val};

/// Tables the store itself needs, created on open (never part of the app definitions).
const BOOTSTRAP: [&str; 3] = [
    "create table if not exists sotun_tenants (\
        id text primary key, created_at text not null) without rowid",
    "create table if not exists sotun_audit (\
        id text primary key, at text not null, tenant_id text not null, user_id text, \
        action text not null, target text, door text not null, request_id text, detail text not null)",
    "create table if not exists sotun_migrations (\
        app text primary key, fingerprint text not null, version text not null, \
        summary text not null) without rowid",
];

/// The SQLite record store. Cheap to share behind an `Arc`.
pub struct SqliteStore {
    pool: SqlitePool,
    catalog: Arc<Catalog>,
    /// The non-destructive migration runs once per process, on first use.
    migrated: OnceCell<()>,
    /// Serialises writers inside this process (SQLite has one writer at a time anyway).
    gate: Arc<Mutex<()>>,
    /// Tenants already registered in `sotun_tenants` by this process.
    known: RwLock<HashSet<Uuid>>,
}

/// Map a SQLite error to the stable error codes the Postgres edition answers with.
fn map_db(e: sqlx::Error) -> Error {
    if let Some(db) = e.as_database_error() {
        match db.kind() {
            ErrorKind::UniqueViolation => {
                tracing::warn!(message = %db.message(), "unique violation");
                return Error::conflict("conflict.duplicate")
                    .detail("a record with the same unique value already exists");
            }
            ErrorKind::ForeignKeyViolation => return Error::conflict("conflict.reference"),
            ErrorKind::NotNullViolation | ErrorKind::CheckViolation => {
                tracing::warn!(message = %db.message(), "database rejected a value");
                return Error::unprocessable("validation.db_constraint")
                    .detail("the database rejected a value (a rule or a limit of its type)");
            }
            _ => {}
        }
        // SQLITE_BUSY (5) and SQLITE_LOCKED (6), including their extended codes
        let primary = db
            .code()
            .and_then(|c| c.parse::<i64>().ok())
            .map(|c| c & 0xff);
        if matches!(primary, Some(5 | 6)) {
            tracing::warn!(message = %db.message(), "database busy");
            return Error::unavailable();
        }
    }
    match e {
        sqlx::Error::RowNotFound => Error::not_found("not_found"),
        sqlx::Error::PoolTimedOut => Error::unavailable(),
        e => {
            tracing::error!(error = %e, "database error");
            Error::internal()
        }
    }
}

trait Db<T> {
    fn db(self) -> Result<T>;
}
impl<T> Db<T> for std::result::Result<T, sqlx::Error> {
    fn db(self) -> Result<T> {
        self.map_err(map_db)
    }
}

/// `sqlite://path`, `sqlite:path`, `sqlite::memory:` or `sqlite://:memory:`.
fn parse_url(url: &str) -> Result<(String, bool)> {
    let bad = || {
        Error::bad_request("database.bad_url")
            .detail("a SQLite database URL looks like `sqlite://data/app.db` or `sqlite::memory:`")
    };
    let rest = url
        .strip_prefix("sqlite://")
        .or_else(|| url.strip_prefix("sqlite:"))
        .ok_or_else(bad)?;
    let rest = rest.split('?').next().unwrap_or("");
    if rest.is_empty() {
        return Err(bad());
    }
    Ok((rest.to_string(), rest == ":memory:"))
}

impl SqliteStore {
    /// True when `url` selects this backend.
    pub fn is_sqlite_url(url: &str) -> bool {
        url.starts_with("sqlite:")
    }

    /// Open (and create when missing) the database file, register the `sx_dec` collation on every
    /// connection and create the store's own tables. App tables are migrated on first use, or by
    /// [`SqliteStore::migrate`].
    pub async fn open(url: &str, apps: Vec<AppDef>) -> Result<Self> {
        let (path, memory) = parse_url(url)?;
        let mut opts = SqliteConnectOptions::new()
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(10))
            .pragma("case_sensitive_like", "ON")
            .collation("sx_dec", dec_cmp);
        if memory {
            opts = opts.in_memory(true).shared_cache(false);
        } else {
            if let Some(dir) = std::path::Path::new(&path)
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
            {
                std::fs::create_dir_all(dir).map_err(|e| {
                    tracing::error!(error = %e, "cannot create the database folder");
                    Error::internal().detail("cannot create the folder of the database file")
                })?;
            }
            opts = opts
                .filename(&path)
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal)
                .synchronous(sqlx::sqlite::SqliteSynchronous::Normal);
        }
        // A memory database lives and dies with its one connection.
        let pool = SqlitePoolOptions::new()
            .max_connections(if memory { 1 } else { 8 })
            .min_connections(u32::from(memory))
            .idle_timeout(if memory {
                None
            } else {
                Some(Duration::from_secs(600))
            })
            .max_lifetime(None)
            .acquire_timeout(Duration::from_secs(30))
            .connect_with(opts)
            .await
            .db()?;
        for s in BOOTSTRAP {
            sqlx::query(s).execute(&pool).await.db()?;
        }
        let catalog = Catalog::new(apps);
        Ok(Self {
            pool,
            catalog: Arc::new(catalog),
            migrated: OnceCell::new(),
            gate: Arc::new(Mutex::new(())),
            known: RwLock::new(HashSet::new()),
        })
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// The pool, for tests and tooling that need the file itself.
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// What `migrate` would do to the file now.
    pub async fn plan(&self) -> Result<Plan> {
        let mut c = self.pool.acquire().await.db()?;
        Ok(ddl::plan(&mut c, &self.catalog).await?.plan)
    }

    /// Bring the file to the definitions. Destructive steps (drops) run only with
    /// `allow_destructive`. Returns how many steps were applied.
    pub async fn migrate(&self, allow_destructive: bool) -> Result<usize> {
        let g = Arc::clone(&self.gate).lock_owned().await;
        self.migrate_locked(g, allow_destructive).await
    }

    async fn migrate_locked(
        &self,
        gate: tokio::sync::OwnedMutexGuard<()>,
        allow_destructive: bool,
    ) -> Result<usize> {
        // Runs as its own task: a migration holds a transaction with foreign keys off on one
        // connection, and a caller that is dropped half way (a client hanging up) must not
        // hand that connection back to the pool in this state.
        let (pool, catalog) = (self.pool.clone(), Arc::clone(&self.catalog));
        tokio::spawn(async move {
            // held until the migration has finished, even when the caller is gone: the next
            // caller must plan against the file as this one leaves it
            let _gate = gate;
            let mut c = pool.acquire().await.db()?;
            let n = if !allow_destructive && ddl::up_to_date(&mut c, &catalog).await? {
                0
            } else {
                let planned = ddl::plan(&mut c, &catalog).await?;
                if !allow_destructive {
                    for s in planned
                        .plan
                        .steps
                        .iter()
                        .filter(|s| s.kind == crate::StepKind::Destructive)
                    {
                        tracing::warn!(step = %s.summary, "destructive step not applied; run the migration with --allow-destructive");
                    }
                }
                ddl::run(&mut c, &catalog, &planned, allow_destructive).await?
            };
            // Inherited fields and roll-ups follow the definitions even when a change needs no
            // DDL, so they are brought in line on every migration; rows already right are not
            // written.
            link::backfill(&mut c, &catalog).await?;
            Ok(n)
        })
        .await
        .map_err(|_| Error::internal())?
    }

    /// Resolve the caller's tenant, migrate once, and register the tenant (a local file has no
    /// separate tenant provisioning step).
    async fn ensure(&self, p: &Principal) -> Result<Uuid> {
        let tenant = p.require_tenant()?;
        self.migrated
            .get_or_try_init(|| async {
                let g = Arc::clone(&self.gate).lock_owned().await;
                self.migrate_locked(g, false).await.map(|_| ())
            })
            .await?;
        let known = self.known.read().is_ok_and(|k| k.contains(&tenant));
        if !known {
            {
                let _g = self.gate.lock().await;
                sqlx::query("insert or ignore into sotun_tenants (id, created_at) values (?1, ?2)")
                    .bind(tenant.to_string())
                    .bind(now_instant())
                    .execute(&self.pool)
                    .await
                    .db()?;
            }
            if let Ok(mut k) = self.known.write() {
                k.insert(tenant);
            }
        }
        Ok(tenant)
    }

    async fn begin_write(&self) -> Result<sqlx::Transaction<'static, sqlx::Sqlite>> {
        self.pool.begin_with("begin immediate").await.db()
    }

    async fn tenants_impl(&self) -> Result<Vec<Uuid>> {
        let rows = sqlx::query("select id from sotun_tenants order by id")
            .fetch_all(&self.pool)
            .await
            .db()?;
        Ok(rows
            .iter()
            .filter_map(|r| {
                r.try_get_unchecked::<String, _>(0)
                    .ok()
                    .and_then(|s| Uuid::parse_str(&s).ok())
            })
            .collect())
    }
}

// ----------------------------------------------------------------------------------- helpers

fn readable(a: &Access, name: &str) -> bool {
    a.read.as_ref().is_none_or(|l| l.iter().any(|x| x == name))
}

/// User fields to put in the output record, in definition order.
fn out_fields<'m>(
    model: &'m ModelDef,
    a: &Access,
    requested: Option<&[String]>,
    all_relations: bool,
) -> Result<Vec<&'m str>> {
    let mut out: Vec<&str> = vec![];
    if let Some(list) = requested {
        for name in list {
            if SYSTEM_COLUMNS.contains(&name.as_str()) {
                continue;
            }
            let Some((k, f)) = model.fields.get_key_value(name) else {
                let hint = match suggest(name, model.fields.keys().map(String::as_str)) {
                    Some(d) => format!("did you mean `{d}`?"),
                    None => "check the field names of the model".to_string(),
                };
                return Err(Error::bad_request("query.unknown_field")
                    .detail(format!("the model has no field `{name}`; {hint}")));
            };
            if !readable(a, name) {
                return Err(Error::forbidden("forbidden.field")
                    .detail(format!("you may not read `{name}`")));
            }
            if !f.is_virtual_computed() && !out.contains(&k.as_str()) {
                out.push(k);
            }
        }
        return Ok(out);
    }
    for (k, f) in &model.fields {
        if f.is_virtual_computed() || !readable(a, k) {
            continue;
        }
        if f.is_stored() || all_relations {
            out.push(k);
        }
    }
    Ok(out)
}

fn scope_sql(model: &ModelDef, a: &Access, binds: &mut Vec<Val>) -> Result<Option<String>> {
    match &a.scope {
        None => Ok(None),
        Some(f) => Ok(Some(
            Compiler {
                model,
                literal: false,
                alias: "r",
                allowed: None,
                binds,
            }
            .compile(f)?,
        )),
    }
}

fn push(binds: &mut Vec<Val>, v: Val) -> String {
    binds.push(v);
    format!("?{}", binds.len())
}

fn resolve_sort(model: &ModelDef, a: &Access, requested: &[String]) -> Result<Vec<SortKey>> {
    let src: Vec<String> = if !requested.is_empty() {
        requested.to_vec()
    } else if !model.sort.is_empty() {
        model.sort.clone()
    } else {
        vec!["-created_at".into()]
    };
    let mut keys: Vec<SortKey> = vec![];
    for s in &src {
        let (desc, name) = match s.strip_prefix('-') {
            Some(n) => (true, n),
            None => (false, s.strip_prefix('+').unwrap_or(s)),
        };
        let Some((ty, def)) = column_info(model, name) else {
            let hint = match suggest(name, model.fields.keys().map(String::as_str)) {
                Some(d) => format!("; did you mean `{d}`?"),
                None => String::new(),
            };
            return Err(Error::bad_request("sort.unknown_field")
                .detail(format!("cannot sort by `{name}`{hint}")));
        };
        if matches!(ty, FieldType::Json | FieldType::File) {
            return Err(Error::bad_request("sort.invalid")
                .detail(format!("`{name}` holds JSON and cannot be sorted")));
        }
        if def.is_some() && !readable(a, name) {
            return Err(
                Error::forbidden("forbidden.field").detail(format!("you may not sort by `{name}`"))
            );
        }
        if keys.iter().any(|k| k.name == name) {
            continue;
        }
        keys.push(SortKey {
            name: name.to_string(),
            desc,
            ty,
        });
    }
    if !keys.iter().any(|k| k.name == "id") {
        let ty = column_info(model, "id")
            .map(|x| x.0)
            .unwrap_or(FieldType::Ref);
        keys.push(SortKey {
            name: "id".into(),
            desc: false,
            ty,
        });
    }
    Ok(keys)
}

fn sort_sig(keys: &[SortKey]) -> String {
    hash8(
        &keys
            .iter()
            .map(|k| format!("{}{}", if k.desc { "-" } else { "" }, k.name))
            .collect::<Vec<_>>()
            .join(","),
    )
}

fn decode_cursor(c: &str, sig: &str) -> Result<Vec<Value>> {
    let bad =
        || Error::bad_request("cursor.invalid").detail("the cursor does not belong to this query");
    let raw = URL_SAFE_NO_PAD.decode(c).map_err(|_| bad())?;
    let v: Value = serde_json::from_slice(&raw).map_err(|_| bad())?;
    if v.get("s").and_then(Value::as_str) != Some(sig) {
        return Err(bad());
    }
    v.get("v")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(bad)
}

fn encode_cursor(sig: &str, vals: Vec<Value>) -> String {
    URL_SAFE_NO_PAD.encode(json!({ "s": sig, "v": vals }).to_string())
}

fn out_of_scope() -> Error {
    Error::forbidden("forbidden.scope").detail("the record is outside the rows you may access")
}

/// Scale of a decimal column (system columns have none; 6 is the type default).
fn scale_of(model: &ModelDef, name: &str) -> u8 {
    model.fields.get(name).map_or(6, |f| f.effective_scale())
}

/// One column of a row as its JSON value (the shape the Postgres edition returns).
fn decode_col(row: &SqliteRow, name: &str, ty: FieldType, scale: u8) -> Result<Value> {
    Ok(match ty {
        FieldType::Int => row
            .try_get_unchecked::<Option<i64>, _>(name)
            .db()?
            .map_or(Value::Null, Value::from),
        FieldType::Bool => row
            .try_get_unchecked::<Option<i64>, _>(name)
            .db()?
            .map_or(Value::Null, |i| Value::Bool(i != 0)),
        FieldType::Decimal | FieldType::Money => row
            .try_get_unchecked::<Option<String>, _>(name)
            .db()?
            .map_or(Value::Null, |s| Value::String(fmt_dec(&s, scale))),
        FieldType::Json | FieldType::File => {
            match row.try_get_unchecked::<Option<String>, _>(name).db()? {
                None => Value::Null,
                Some(s) => serde_json::from_str(&s).map_err(|_| {
                    Error::internal().detail("a stored JSON value is not valid JSON")
                })?,
            }
        }
        _ => row
            .try_get_unchecked::<Option<String>, _>(name)
            .db()?
            .map_or(Value::Null, Value::String),
    })
}

/// A failed insert or update, told in the definition's own words: a violated `constraints:` check
/// answers 422 `validation.failed` with the YAML `message`; a duplicate unique value answers 409
/// `conflict.duplicate` naming the field(s). Anything else goes through [`map_db`].
fn write_error(table: &str, m: &ModelDef, e: sqlx::Error) -> Error {
    let Some(db) = e.as_database_error() else {
        return map_db(e);
    };
    let msg = db.message().to_string();
    match db.kind() {
        ErrorKind::CheckViolation => {
            let name = msg
                .strip_prefix("CHECK constraint failed: ")
                .unwrap_or("")
                .trim();
            if let Some(c) = m
                .constraints
                .iter()
                .find(|c| obj_name_is(name, "c", table, &c.name))
            {
                let text = c
                    .message
                    .as_ref()
                    .map(|i| i.get("en"))
                    .filter(|s| !s.is_empty())
                    .map_or_else(
                        || format!("constraint `{}` is not satisfied", c.name),
                        String::from,
                    );
                return Error::validation(vec![
                    FieldError::new(
                        format!("/constraints/{}", c.name),
                        "validation.constraint",
                        text,
                    )
                    .hint("change the values so the rule holds, then send the record again"),
                ]);
            }
        }
        ErrorKind::UniqueViolation => {
            // "UNIQUE constraint failed: tbl.col1, tbl.col2" (tenant_id leads every unique index)
            let cols: Vec<String> = msg
                .strip_prefix("UNIQUE constraint failed: ")
                .unwrap_or("")
                .split(", ")
                .map(|c| c.rsplit('.').next().unwrap_or(c).trim().to_string())
                .filter(|c| !c.is_empty() && c != "tenant_id")
                .collect();
            let mut keys: Vec<Vec<String>> = m
                .fields
                .iter()
                .filter(|(_, f)| f.unique)
                .map(|(k, _)| vec![k.clone()])
                .collect();
            keys.extend(m.unique.iter().cloned());
            keys.extend(
                m.indexes
                    .iter()
                    .filter(|i| i.unique)
                    .map(|i| i.fields.clone()),
            );
            let same = |k: &Vec<String>| {
                k.len() == cols.len() && k.iter().all(|c| cols.iter().any(|x| x == c))
            };
            if let Some(found) = keys.iter().find(|k| same(k)) {
                return Error::conflict("conflict.duplicate")
                    .detail(format!(
                        "a record with the same value of {} already exists",
                        found
                            .iter()
                            .map(|c| format!("`{c}`"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                    .with_errors(
                        found
                            .iter()
                            .map(|c| {
                                FieldError::new(
                                    format!("/fields/{c}"),
                                    "validation.unique",
                                    "this value is already used by another record",
                                )
                            })
                            .collect(),
                    );
            }
        }
        _ => {}
    }
    map_db(e)
}

fn reference_error(field: &str) -> Error {
    Error::conflict("conflict.reference")
        .detail("the record points at a record that does not exist in this workspace")
        .with_errors(vec![FieldError::new(
            format!("/fields/{field}"),
            "validation.reference",
            "no such record in this workspace",
        )])
}

// ----------------------------------------------------------------------------------- reading

impl SqliteStore {
    /// Records for `rows`: stored columns decoded, relation lists filled in (batched).
    #[allow(clippy::too_many_arguments)]
    async fn records(
        &self,
        conn: &mut SqliteConnection,
        tenant: &str,
        app: &AppDef,
        mk: &str,
        model: &ModelDef,
        fields: &[&str],
        rows: &[SqliteRow],
    ) -> Result<Vec<Record>> {
        let ids: Vec<String> = rows
            .iter()
            .map(|r| r.try_get_unchecked::<String, _>("id").db())
            .collect::<Result<_>>()?;
        let rels = self
            .relations(conn, tenant, app, mk, model, fields, &ids)
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for (row, id) in rows.iter().zip(&ids) {
            let mut rec = Record::new();
            for c in SYSTEM_COLUMNS {
                let ty = system_column_type(c).unwrap_or(FieldType::String);
                rec.insert(c.to_string(), decode_col(row, c, ty, 0)?);
            }
            for key in fields {
                let Some(f) = model.fields.get(*key) else {
                    continue;
                };
                if f.is_virtual_computed() {
                    continue;
                }
                if f.is_stored() {
                    rec.insert(
                        key.to_string(),
                        decode_col(row, key, f.ty, f.effective_scale())?,
                    );
                } else if matches!(f.ty, FieldType::Many2many | FieldType::One2many) {
                    let list = rels
                        .get(&(key.to_string(), id.clone()))
                        .cloned()
                        .unwrap_or_default();
                    rec.insert(key.to_string(), Value::Array(list));
                }
            }
            out.push(rec);
        }
        Ok(out)
    }

    /// many2many / one2many id lists for the given records, at most 1000 per record.
    #[allow(clippy::too_many_arguments)]
    async fn relations(
        &self,
        conn: &mut SqliteConnection,
        tenant: &str,
        app: &AppDef,
        mk: &str,
        model: &ModelDef,
        fields: &[&str],
        ids: &[String],
    ) -> Result<HashMap<(String, String), Vec<Value>>> {
        let mut out: HashMap<(String, String), Vec<Value>> = HashMap::new();
        if ids.is_empty() {
            return Ok(out);
        }
        for key in fields {
            let Some(f) = model.fields.get(*key) else {
                continue;
            };
            if f.is_virtual_computed() || f.is_stored() {
                continue;
            }
            // (table, owner column, member column, extra condition)
            let (table, owner, member, extra) = match f.ty {
                FieldType::Many2many => (
                    q(&join_table(&app.app, mk, key)),
                    "left_id".to_string(),
                    "right_id".to_string(),
                    "",
                ),
                FieldType::One2many => {
                    let Some(Target::Model(t)) = self.catalog.target(app, f) else {
                        continue;
                    };
                    let Some(inv) = f.inverse.as_deref() else {
                        continue;
                    };
                    (
                        q(&self.catalog.table(&t)),
                        inv.to_string(),
                        "id".to_string(),
                        " and \"archived_at\" is null",
                    )
                }
                _ => continue,
            };
            for chunk in ids.chunks(400) {
                let mut binds = vec![Val::Text(tenant.to_string())];
                let marks: Vec<String> = chunk
                    .iter()
                    .map(|i| push(&mut binds, Val::Text(i.clone())))
                    .collect();
                let sql = format!(
                    "select {o} as o, {m} as m from {table} where \"tenant_id\" = ?1 and {o} in ({}){extra} order by {o}, {m}",
                    marks.join(", "),
                    o = q(&owner),
                    m = q(&member),
                );
                let rows = bound!(sql, binds).fetch_all(&mut *conn).await.db()?;
                for r in &rows {
                    let o: String = r.try_get_unchecked("o").db()?;
                    let m: String = r.try_get_unchecked("m").db()?;
                    let list = out.entry((key.to_string(), o)).or_default();
                    if list.len() < 1000 {
                        list.push(Value::String(m));
                    }
                }
            }
        }
        Ok(out)
    }

    /// One record by id, inside the caller's scope (archived ones included).
    async fn read_one(
        &self,
        conn: &mut SqliteConnection,
        tenant: Uuid,
        m: &ModelRef,
        id: Uuid,
        a: &Access,
        fields: &[&str],
    ) -> Result<Option<Record>> {
        let (app, model) = self.catalog.model(m)?;
        let mut binds = vec![Val::Text(tenant.to_string()), Val::Text(id.to_string())];
        let mut wh = "r.\"tenant_id\" = ?1 and r.\"id\" = ?2".to_string();
        if let Some(s) = scope_sql(model, a, &mut binds)? {
            wh.push_str(&format!(" and ({s})"));
        }
        let sql = format!("select r.* from {} r where {wh}", q(&self.catalog.table(m)));
        let row = bound!(sql, binds).fetch_optional(&mut *conn).await.db()?;
        let Some(row) = row else {
            return Ok(None);
        };
        let mut recs = self
            .records(
                conn,
                &tenant.to_string(),
                app,
                &m.model,
                model,
                fields,
                std::slice::from_ref(&row),
            )
            .await?;
        Ok(recs.pop())
    }

    /// Why a conditional write touched no row.
    #[allow(clippy::too_many_arguments)]
    async fn miss(
        &self,
        conn: &mut SqliteConnection,
        tenant: Uuid,
        m: &ModelRef,
        id: Uuid,
        a: &Access,
        version: Option<i64>,
        want_archived: Option<bool>,
    ) -> Error {
        let model = match self.catalog.model(m) {
            Ok((_, model)) => model,
            Err(e) => return e,
        };
        let mut binds = vec![Val::Text(tenant.to_string()), Val::Text(id.to_string())];
        let mut wh = "r.\"tenant_id\" = ?1 and r.\"id\" = ?2".to_string();
        match scope_sql(model, a, &mut binds) {
            Ok(Some(s)) => wh.push_str(&format!(" and ({s})")),
            Ok(None) => {}
            Err(e) => return e,
        }
        let sql = format!(
            "select r.\"version\" as v, (r.\"archived_at\" is not null) as arch from {} r where {wh}",
            q(&self.catalog.table(m))
        );
        let row = match bound!(sql, binds).fetch_optional(&mut *conn).await {
            Ok(r) => r,
            Err(e) => return map_db(e),
        };
        let Some(row) = row else {
            return Error::not_found("record.not_found");
        };
        let (Ok(v), Ok(arch)) = (
            row.try_get_unchecked::<i64, _>("v"),
            row.try_get_unchecked::<i64, _>("arch"),
        ) else {
            return Error::internal();
        };
        let arch = arch != 0;
        if arch && want_archived == Some(false) {
            return Error::conflict("record.archived")
                .detail("the record is archived; restore it first");
        }
        if !arch && want_archived == Some(true) {
            return Error::conflict("record.not_archived").detail("the record is not archived");
        }
        if let Some(want) = version
            && want != v
        {
            return Error::precondition_failed("record.version_conflict").detail(format!(
                "the record is at version {v}, you sent {want}; reload it and apply your change again"
            ));
        }
        Error::conflict("record.retry")
            .detail("the record changed while it was being written; try again")
    }

    async fn list_impl(&self, p: &Principal, m: &ModelRef, qy: &Query, a: &Access) -> Result<Page> {
        let tenant = self.ensure(p).await?;
        let (app, model) = self.catalog.model(m)?;
        let limit = qy.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
        let fields = out_fields(model, a, qy.fields.as_deref(), false)?;
        let keys = resolve_sort(model, a, &qy.sort)?;
        let sig = sort_sig(&keys);

        let mut binds = vec![Val::Text(tenant.to_string())];
        let mut conds = vec!["r.\"tenant_id\" = ?1".to_string()];
        if !qy.include_archived {
            conds.push("r.\"archived_at\" is null".into());
        }
        if let Some(s) = scope_sql(model, a, &mut binds)? {
            conds.push(format!("({s})"));
        }
        if let Some(f) = &qy.filter {
            let s = Compiler {
                model,
                literal: false,
                alias: "r",
                allowed: a.read.as_deref(),
                binds: &mut binds,
            }
            .compile(f)?;
            conds.push(format!("({s})"));
        }
        if let Some(c) = &qy.cursor {
            let vals = decode_cursor(c, &sig)?;
            conds.push(keyset(&keys, &vals, &mut binds, model)?);
        }
        let order = keys
            .iter()
            .map(SortKey::order_sql)
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "select r.* from {} r where {} order by {order} limit {}",
            q(&self.catalog.table(m)),
            conds.join(" and "),
            limit + 1
        );
        let mut tx = self.pool.begin().await.db()?;
        let rows = bound!(sql, binds).fetch_all(&mut *tx).await.db()?;
        let more = rows.len() > limit;
        let page = &rows[..rows.len().min(limit)];
        let items = self
            .records(
                &mut tx,
                &tenant.to_string(),
                app,
                &m.model,
                model,
                &fields,
                page,
            )
            .await?;
        let next_cursor = match (more, page.last()) {
            (true, Some(last)) => {
                let mut vals = Vec::with_capacity(keys.len());
                for k in &keys {
                    vals.push(decode_col(last, &k.name, k.ty, scale_of(model, &k.name))?);
                }
                Some(encode_cursor(&sig, vals))
            }
            _ => None,
        };
        Ok(Page { items, next_cursor })
    }

    async fn get_impl(&self, p: &Principal, m: &ModelRef, id: Uuid, a: &Access) -> Result<Record> {
        let tenant = self.ensure(p).await?;
        let (_, model) = self.catalog.model(m)?;
        let fields = out_fields(model, a, None, true)?;
        let mut tx = self.pool.begin().await.db()?;
        self.read_one(&mut tx, tenant, m, id, a, &fields)
            .await?
            .ok_or_else(|| Error::not_found("record.not_found"))
    }
}

// ----------------------------------------------------------------------------------- writing

impl SqliteStore {
    /// Every ref and many2many value must name a record of the same tenant. Postgres gets this
    /// from one schema per tenant; here the foreign key only knows ids, so it is checked.
    async fn check_targets(
        &self,
        conn: &mut SqliteConnection,
        tenant: &str,
        app: &AppDef,
        model: &ModelDef,
        prep: &Prepared,
    ) -> Result<()> {
        for (c, t) in &prep.cols {
            let Some(f) = model.fields.get(c) else {
                continue;
            };
            if f.ty != FieldType::Ref {
                continue;
            }
            let Some(Target::Model(tm)) = self.catalog.target(app, f) else {
                continue;
            };
            let Val::Text(id) = to_val(t)? else {
                continue;
            };
            let sql = format!(
                "select 1 from {} where \"tenant_id\" = ?1 and \"id\" = ?2",
                q(&self.catalog.table(&tm))
            );
            let found = sqlx::query(AssertSqlSafe(sql))
                .bind(tenant.to_string())
                .bind(id)
                .fetch_optional(&mut *conn)
                .await
                .db()?;
            if found.is_none() {
                return Err(reference_error(c));
            }
        }
        for (field, ids) in &prep.m2m {
            let Some(f) = model.fields.get(field) else {
                continue;
            };
            let Some(Target::Model(tm)) = self.catalog.target(app, f) else {
                continue;
            };
            let uniq = dedupe(ids);
            let mut seen = 0usize;
            for chunk in uniq.chunks(400) {
                let mut binds = vec![Val::Text(tenant.to_string())];
                let marks: Vec<String> = chunk
                    .iter()
                    .map(|i| push(&mut binds, Val::Text(i.clone())))
                    .collect();
                let sql = format!(
                    "select count(*) from {} where \"tenant_id\" = ?1 and \"id\" in ({})",
                    q(&self.catalog.table(&tm)),
                    marks.join(", ")
                );
                let n: i64 = bound!(sql, binds)
                    .fetch_one(&mut *conn)
                    .await
                    .db()?
                    .try_get_unchecked(0)
                    .db()?;
                seen += usize::try_from(n).unwrap_or(0);
            }
            if seen != uniq.len() {
                return Err(reference_error(field));
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn write_m2m(
        &self,
        conn: &mut SqliteConnection,
        tenant: &str,
        app: &AppDef,
        mk: &str,
        id: Uuid,
        field: &str,
        ids: &[Uuid],
    ) -> Result<()> {
        let j = q(&join_table(&app.app, mk, field));
        sqlx::query(AssertSqlSafe(format!(
            "delete from {j} where \"left_id\" = ?1 and \"tenant_id\" = ?2"
        )))
        .bind(id.to_string())
        .bind(tenant.to_string())
        .execute(&mut *conn)
        .await
        .db()?;
        for rid in dedupe(ids) {
            sqlx::query(AssertSqlSafe(format!(
                "insert into {j} (\"left_id\", \"right_id\", \"tenant_id\") values (?1, ?2, ?3)"
            )))
            .bind(id.to_string())
            .bind(rid)
            .bind(tenant.to_string())
            .execute(&mut *conn)
            .await
            .db()?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn audit(
        &self,
        conn: &mut SqliteConnection,
        tenant: Uuid,
        p: &Principal,
        m: &ModelRef,
        model: &ModelDef,
        a: &Access,
        verb: &str,
        id: Uuid,
        names: &[String],
        changes: Option<Value>,
    ) -> Result<()> {
        if !model.audit {
            return Ok(());
        }
        sqlx::query(
            "insert into sotun_audit (id, at, tenant_id, user_id, action, target, door, request_id, detail) \
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(now_instant())
        .bind(tenant.to_string())
        .bind(p.user_id.map(|u| u.to_string()))
        .bind(format!("{}.{}.{verb}", m.app, m.model))
        .bind(format!("{}.{}:{id}", m.app, m.model))
        .bind(a.door.as_str())
        .bind(a.request_id.clone())
        .bind(
            match changes {
                Some(c) => json!({ "fields": names, "changes": c }),
                None => json!({ "fields": names }),
            }
            .to_string(),
        )
        .execute(&mut *conn)
        .await
        .db()?;
        Ok(())
    }

    async fn create_tx(
        &self,
        conn: &mut SqliteConnection,
        tenant: Uuid,
        p: &Principal,
        m: &ModelRef,
        input: &Record,
        a: &Access,
    ) -> Result<Record> {
        let (app, model) = self.catalog.model(m)?;
        let tenant_s = tenant.to_string();
        let mut input = input.clone();
        let mut engine = a.engine_fields.clone();
        link::before_create(conn, &self.catalog, &tenant_s, m, &mut input, &mut engine).await?;
        let prep = prepare(model, &input, true, a.write.as_deref(), &engine)?;
        let fields = out_fields(model, a, None, true)?;
        self.check_targets(conn, &tenant_s, app, model, &prep)
            .await?;
        let id = Uuid::now_v7();
        let now = now_instant();
        let uid = p.user_id.map_or(Val::Null, |u| Val::Text(u.to_string()));
        let mut binds: Vec<Val> = vec![];
        let mut cols = vec![
            q("id"),
            q("tenant_id"),
            q("created_at"),
            q("created_by"),
            q("updated_at"),
            q("updated_by"),
            q("version"),
        ];
        let mut vals = vec![
            push(&mut binds, Val::Text(id.to_string())),
            push(&mut binds, Val::Text(tenant_s.clone())),
            push(&mut binds, Val::Text(now.clone())),
            push(&mut binds, uid.clone()),
            push(&mut binds, Val::Text(now)),
            push(&mut binds, uid.clone()),
            push(&mut binds, Val::Int(1)),
        ];
        for (c, t) in &prep.cols {
            cols.push(q(c));
            vals.push(push(&mut binds, to_val(t)?));
        }
        let table = self.catalog.table(m);
        let sql = format!(
            "insert into {} ({}) values ({})",
            q(&table),
            cols.join(", "),
            vals.join(", ")
        );
        bound!(sql, binds)
            .execute(&mut *conn)
            .await
            .map_err(|e| write_error(&table, model, e))?;
        for (field, ids) in &prep.m2m {
            self.write_m2m(conn, &tenant_s, app, &m.model, id, field, ids)
                .await?;
        }
        let parents = link::rollup_parents(conn, &self.catalog, &tenant_s, m, id).await?;
        link::settle(conn, &self.catalog, &tenant_s, &uid, m, parents).await?;
        let rec = self
            .read_one(conn, tenant, m, id, a, &fields)
            .await?
            .ok_or_else(out_of_scope)?;
        self.audit(
            conn,
            tenant,
            p,
            m,
            model,
            a,
            "create",
            id,
            &prep.names,
            None,
        )
        .await?;
        Ok(rec)
    }

    /// The target row must be inside the caller's scope before any link logic runs, so a caller
    /// who may not touch the row learns nothing about its parent (`parent.locked`, inherited or
    /// roll-up checks) and the parent is never recomputed for it (SEC-9c, the same rule as
    /// `pg::lock_in_scope`; `begin immediate` already serialises writers, so no row lock). No
    /// version or archive condition on purpose: `miss` still reports those conflicts afterwards.
    async fn require_in_scope(
        &self,
        conn: &mut SqliteConnection,
        tenant: &str,
        m: &ModelRef,
        model: &ModelDef,
        id: Uuid,
        a: &Access,
    ) -> Result<()> {
        let mut binds = vec![Val::Text(tenant.to_string()), Val::Text(id.to_string())];
        let mut wh = "r.\"tenant_id\" = ?1 and r.\"id\" = ?2".to_string();
        if let Some(s) = scope_sql(model, a, &mut binds)? {
            wh.push_str(&format!(" and ({s})"));
        }
        let sql = format!(
            "select 1 as x from {} r where {wh}",
            q(&self.catalog.table(m))
        );
        bound!(sql, binds)
            .fetch_optional(&mut *conn)
            .await
            .db()?
            .map(|_| ())
            .ok_or_else(|| Error::not_found("record.not_found"))
    }

    #[allow(clippy::too_many_arguments)]
    async fn update_tx(
        &self,
        conn: &mut SqliteConnection,
        tenant: Uuid,
        p: &Principal,
        m: &ModelRef,
        id: Uuid,
        version: i64,
        patch: &Record,
        a: &Access,
    ) -> Result<Record> {
        let (app, model) = self.catalog.model(m)?;
        let tenant_s = tenant.to_string();
        self.require_in_scope(conn, &tenant_s, m, model, id, a)
            .await?;
        let extra = link::before_update(conn, &self.catalog, &tenant_s, m, id, patch).await?;
        let mut engine = a.engine_fields.clone();
        engine.extend(extra);
        let prep = prepare(model, patch, false, a.write.as_deref(), &engine)?;
        if prep.cols.is_empty() && prep.m2m.is_empty() {
            return Err(Error::unprocessable("validation.empty")
                .detail("the patch has no fields to change"));
        }
        let fields = out_fields(model, a, None, true)?;
        self.check_targets(conn, &tenant_s, app, model, &prep)
            .await?;
        let table = self.catalog.table(m);
        let mut binds = vec![Val::Text(tenant_s.clone())];
        let mut sets: Vec<String> = vec![];
        for (c, t) in &prep.cols {
            let ph = push(&mut binds, to_val(t)?);
            sets.push(format!("{} = {ph}", q(c)));
        }
        sets.push("\"version\" = \"version\" + 1".into());
        let now = push(&mut binds, Val::Text(now_instant()));
        sets.push(format!("\"updated_at\" = {now}"));
        let who = p.user_id.map_or(Val::Null, |u| Val::Text(u.to_string()));
        let by = push(&mut binds, who.clone());
        sets.push(format!("\"updated_by\" = {by}"));
        let idp = push(&mut binds, Val::Text(id.to_string()));
        let vp = push(&mut binds, Val::Int(version));
        let mut wh = format!(
            "r.\"tenant_id\" = ?1 and r.\"id\" = {idp} and r.\"version\" = {vp} and r.\"archived_at\" is null"
        );
        if let Some(s) = scope_sql(model, a, &mut binds)? {
            wh.push_str(&format!(" and ({s})"));
        }
        let sql = format!(
            "update {} as r set {} where {wh}",
            q(&table),
            sets.join(", ")
        );
        let valued = crate::audit_value_names(model, &prep.names);
        let before = if valued.is_empty() {
            None
        } else {
            self.read_one(conn, tenant, m, id, a, &valued).await?
        };
        let mut parents = link::rollup_parents(conn, &self.catalog, &tenant_s, m, id).await?;
        let done = bound!(sql, binds)
            .execute(&mut *conn)
            .await
            .map_err(|e| write_error(&table, model, e))?;
        if done.rows_affected() == 0 {
            return Err(self
                .miss(conn, tenant, m, id, a, Some(version), Some(false))
                .await);
        }
        for (field, ids) in &prep.m2m {
            self.write_m2m(conn, &tenant_s, app, &m.model, id, field, ids)
                .await?;
        }
        parents.extend(link::rollup_parents(conn, &self.catalog, &tenant_s, m, id).await?);
        link::settle(conn, &self.catalog, &tenant_s, &who, m, parents).await?;
        link::propagate(conn, &self.catalog, &tenant_s, &who, m, id, &prep.names).await?;
        let rec = self
            .read_one(conn, tenant, m, id, a, &fields)
            .await?
            .ok_or_else(out_of_scope)?;
        let changes = match &before {
            Some(before) => self
                .read_one(conn, tenant, m, id, a, &valued)
                .await?
                .and_then(|after| crate::audit_changes(&valued, before, &after)),
            None => None,
        };
        self.audit(
            conn,
            tenant,
            p,
            m,
            model,
            a,
            "update",
            id,
            &prep.names,
            changes,
        )
        .await?;
        Ok(rec)
    }

    #[allow(clippy::too_many_arguments)]
    async fn delete_tx(
        &self,
        conn: &mut SqliteConnection,
        tenant: Uuid,
        p: &Principal,
        m: &ModelRef,
        id: Uuid,
        version: i64,
        a: &Access,
    ) -> Result<Record> {
        let (_, model) = self.catalog.model(m)?;
        let fields = out_fields(model, a, None, true)?;
        let before = self
            .read_one(conn, tenant, m, id, a, &fields)
            .await?
            .ok_or_else(|| Error::not_found("record.not_found"))?;
        let tenant_s = tenant.to_string();
        link::before_remove(conn, &self.catalog, &tenant_s, m, id).await?;
        let parents = link::rollup_parents(conn, &self.catalog, &tenant_s, m, id).await?;
        let who = p.user_id.map_or(Val::Null, |u| Val::Text(u.to_string()));
        let mut binds = vec![
            Val::Text(tenant.to_string()),
            Val::Text(id.to_string()),
            Val::Int(version),
        ];
        let mut wh = "r.\"tenant_id\" = ?1 and r.\"id\" = ?2 and r.\"version\" = ?3".to_string();
        if model.archive {
            wh.push_str(" and r.\"archived_at\" is null");
        }
        if let Some(s) = scope_sql(model, a, &mut binds)? {
            wh.push_str(&format!(" and ({s})"));
        }
        let table = q(&self.catalog.table(m));
        let sql = if model.archive {
            let now = push(&mut binds, Val::Text(now_instant()));
            let by = push(&mut binds, who.clone());
            format!(
                "update {table} as r set \"archived_at\" = {now}, \"version\" = \"version\" + 1, \"updated_at\" = {now}, \"updated_by\" = {by} where {wh}"
            )
        } else {
            format!("delete from {table} as r where {wh}")
        };
        let done = bound!(sql, binds).execute(&mut *conn).await.db()?;
        if done.rows_affected() == 0 {
            return Err(self
                .miss(
                    conn,
                    tenant,
                    m,
                    id,
                    a,
                    Some(version),
                    model.archive.then_some(false),
                )
                .await);
        }
        link::settle(conn, &self.catalog, &tenant_s, &who, m, parents).await?;
        self.audit(conn, tenant, p, m, model, a, "delete", id, &[], None)
            .await?;
        Ok(before)
    }

    async fn restore_tx(
        &self,
        conn: &mut SqliteConnection,
        tenant: Uuid,
        p: &Principal,
        m: &ModelRef,
        id: Uuid,
        a: &Access,
    ) -> Result<Record> {
        let (_, model) = self.catalog.model(m)?;
        if !model.archive {
            return Err(Error::unprocessable("model.not_archivable").detail(format!(
                "`{}` does not archive records, so there is nothing to restore",
                m.label()
            )));
        }
        let fields = out_fields(model, a, None, true)?;
        let tenant_s = tenant.to_string();
        self.require_in_scope(conn, &tenant_s, m, model, id, a)
            .await?;
        link::before_remove(conn, &self.catalog, &tenant_s, m, id).await?;
        let who = p.user_id.map_or(Val::Null, |u| Val::Text(u.to_string()));
        let mut binds = vec![Val::Text(tenant.to_string()), Val::Text(id.to_string())];
        let mut wh =
            "r.\"tenant_id\" = ?1 and r.\"id\" = ?2 and r.\"archived_at\" is not null".to_string();
        if let Some(s) = scope_sql(model, a, &mut binds)? {
            wh.push_str(&format!(" and ({s})"));
        }
        let now = push(&mut binds, Val::Text(now_instant()));
        let by = push(&mut binds, who.clone());
        let sql = format!(
            "update {} as r set \"archived_at\" = null, \"version\" = \"version\" + 1, \"updated_at\" = {now}, \"updated_by\" = {by} where {wh}",
            q(&self.catalog.table(m))
        );
        let done = bound!(sql, binds)
            .execute(&mut *conn)
            .await
            .map_err(|e| write_error(&self.catalog.table(m), model, e))?;
        if done.rows_affected() == 0 {
            return Err(self.miss(conn, tenant, m, id, a, None, Some(true)).await);
        }
        let parents = link::rollup_parents(conn, &self.catalog, &tenant_s, m, id).await?;
        link::settle(conn, &self.catalog, &tenant_s, &who, m, parents).await?;
        let rec = self
            .read_one(conn, tenant, m, id, a, &fields)
            .await?
            .ok_or_else(out_of_scope)?;
        self.audit(conn, tenant, p, m, model, a, "restore", id, &[], None)
            .await?;
        Ok(rec)
    }

    #[allow(clippy::too_many_arguments)]
    async fn increment_tx(
        &self,
        conn: &mut SqliteConnection,
        tenant: Uuid,
        p: &Principal,
        m: &ModelRef,
        id: Uuid,
        field: &str,
        by: i64,
        a: &Access,
    ) -> Result<Record> {
        let (_, model) = self.catalog.model(m)?;
        self.require_in_scope(conn, &tenant.to_string(), m, model, id, a)
            .await?;
        let fields = out_fields(model, a, None, true)?;
        let current = self
            .read_one(conn, tenant, m, id, a, &fields)
            .await?
            .ok_or_else(|| Error::not_found("record.not_found"))?;
        let (version, patch) = crate::counter_patch(model, &current, field, by)?;
        self.update_tx(conn, tenant, p, m, id, version, &patch, a)
            .await
    }

    /// End a write transaction: commit on success, roll back on any error.
    async fn finish<T>(tx: sqlx::Transaction<'static, sqlx::Sqlite>, r: Result<T>) -> Result<T> {
        match r {
            Ok(v) => {
                tx.commit().await.db()?;
                Ok(v)
            }
            Err(e) => {
                let _ = tx.rollback().await;
                Err(e)
            }
        }
    }
}

fn dedupe<T: ToString>(ids: &[T]) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.iter()
        .map(ToString::to_string)
        .filter(|s| seen.insert(s.clone()))
        .collect()
}

impl RecordStore for SqliteStore {
    fn list<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        qy: &'a Query,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Page>> {
        Box::pin(self.list_impl(p, m, qy, a))
    }
    fn get<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        id: Uuid,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Record>> {
        Box::pin(self.get_impl(p, m, id, a))
    }
    fn create<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        input: &'a Record,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Record>> {
        Box::pin(async move {
            let tenant = self.ensure(p).await?;
            let _g = self.gate.lock().await;
            let mut tx = self.begin_write().await?;
            let r = self.create_tx(&mut tx, tenant, p, m, input, a).await;
            Self::finish(tx, r).await
        })
    }
    fn update<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        id: Uuid,
        version: i64,
        patch: &'a Record,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Record>> {
        Box::pin(async move {
            let tenant = self.ensure(p).await?;
            let _g = self.gate.lock().await;
            let mut tx = self.begin_write().await?;
            let r = self
                .update_tx(&mut tx, tenant, p, m, id, version, patch, a)
                .await;
            Self::finish(tx, r).await
        })
    }
    fn increment<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        id: Uuid,
        field: &'a str,
        by: i64,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Record>> {
        Box::pin(async move {
            let tenant = self.ensure(p).await?;
            let _g = self.gate.lock().await;
            let mut tx = self.begin_write().await?;
            let r = self
                .increment_tx(&mut tx, tenant, p, m, id, field, by, a)
                .await;
            Self::finish(tx, r).await
        })
    }
    fn delete<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        id: Uuid,
        version: i64,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Record>> {
        Box::pin(async move {
            let tenant = self.ensure(p).await?;
            let _g = self.gate.lock().await;
            let mut tx = self.begin_write().await?;
            let r = self.delete_tx(&mut tx, tenant, p, m, id, version, a).await;
            Self::finish(tx, r).await
        })
    }
    fn restore<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        id: Uuid,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Record>> {
        Box::pin(async move {
            let tenant = self.ensure(p).await?;
            let _g = self.gate.lock().await;
            let mut tx = self.begin_write().await?;
            let r = self.restore_tx(&mut tx, tenant, p, m, id, a).await;
            Self::finish(tx, r).await
        })
    }
    fn aggregate<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        spec: &'a AggregateSpec,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<AggregateResult>> {
        Box::pin(self.aggregate_impl(p, m, spec, a))
    }
    fn tenants(&self) -> BoxFuture<'_, Result<Vec<Uuid>>> {
        Box::pin(self.tenants_impl())
    }
}
