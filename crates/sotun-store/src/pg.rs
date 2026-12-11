//! Postgres implementation of [`RecordStore`]: tenant schema provisioning (plan + apply with the
//! owner role) and the record operations (with the runtime role under RLS).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sotun_db::Tx;
use sotun_model::util::suggest;
use sotun_model::{AppDef, FieldType, ModelDef};
use sotun_sync::ChangeOp;
use sotun_types::{Error, FieldError, Principal, Result};
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgConnection, PgPool, Row};
use tokio::sync::{Mutex, OnceCell, Semaphore};
use uuid::Uuid;

use crate::catalog::{Catalog, ModelRef, column_info};
use crate::coerce::prepare;
use crate::ddl::{self, Live, LiveCol, LiveTable, Plan, StepKind};
use crate::names::{hash8, join_table, obj_name_is, q, qt, schema_name, tenant_of_schema};
use crate::sql::{
    Compiler, FULLTEXT_MAX_QUERY, Shape, SortKey, Typed, apply, keyset, push, tsquery_cond,
    tsvector_expr,
};
use crate::{
    Access, AggregateResult, AggregateSpec, DEFAULT_LIMIT, MAX_LIMIT, Page, Query, Record,
    RecordStore,
};

mod aggregate;
mod link;
mod provision;

pub const STATEMENT_TIMEOUT_MS: u32 = 15_000;

pub struct PgStore {
    pool: PgPool,
    owner_url: Option<String>,
    owner: OnceCell<PgPool>,
    catalog: Catalog,
    ready: RwLock<HashSet<Uuid>>,
    /// One lock per cold tenant, so a slow first migration only holds up requests for that
    /// tenant (PER-8); removed once the tenant is ready.
    gates: std::sync::Mutex<HashMap<Uuid, Arc<Mutex<()>>>>,
    /// Tenant migrations running at once, kept to the owner pool's size (a waiter queues here
    /// instead of timing out on the pool).
    migrations: Semaphore,
}

/// Connections of the lazily opened owner pool (DDL only).
const OWNER_POOL: u32 = 2;

impl PgStore {
    /// `pool`: runtime role (RLS-bound). `owner_url`: owner role, used lazily and only for DDL.
    pub fn new(pool: PgPool, owner_url: Option<String>, apps: Vec<AppDef>) -> Self {
        Self {
            pool,
            // A blank url counts as unset, like Config::owner_url (no half-configured owner).
            owner_url: owner_url.filter(|u| !u.trim().is_empty()),
            owner: OnceCell::new(),
            catalog: Catalog::new(apps),
            ready: RwLock::new(HashSet::new()),
            gates: std::sync::Mutex::new(HashMap::new()),
            migrations: Semaphore::new(OWNER_POOL as usize),
        }
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    async fn owner(&self) -> Result<&PgPool> {
        self.owner
            .get_or_try_init(|| async {
                let url = self.owner_url.as_deref().ok_or_else(|| {
                    Error::new(500, "store.owner_unavailable").detail(
                        "no owner database url is configured, so tenant tables cannot be created",
                    )
                })?;
                sotun_db::connect(url, OWNER_POOL).await
            })
            .await
    }

    /// Tenants that have a model schema (found through the catalog, not through RLS tables).
    /// Reads `pg_namespace` (world-readable), so it runs on the runtime pool and needs no owner.
    pub async fn tenant_schemas(&self) -> Result<Vec<Uuid>> {
        let rows = sqlx::query("select nspname::text as n from pg_namespace where nspname ~ '^t_[0-9a-f]{32}$' order by 1").fetch_all(&self.pool).await?;
        Ok(rows
            .iter()
            .filter_map(|r| r.try_get::<String, _>("n").ok())
            .filter_map(|n| tenant_of_schema(&n))
            .collect())
    }

    /// The statements `migrate_tenant` would run, without running them.
    pub async fn plan_tenant(&self, tenant: Uuid) -> Result<Plan> {
        self.apply_plan(tenant, false, true).await
    }

    /// Create or bring the tenant's schema up to date. Destructive steps run only with
    /// `allow_destructive`; otherwise they stay in the returned plan, unexecuted.
    pub async fn migrate_tenant(&self, tenant: Uuid, allow_destructive: bool) -> Result<Plan> {
        let plan = self.apply_plan(tenant, allow_destructive, false).await?;
        self.ready
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(tenant);
        Ok(plan)
    }

    async fn apply_plan(
        &self,
        tenant: Uuid,
        allow_destructive: bool,
        dry_run: bool,
    ) -> Result<Plan> {
        let schema = schema_name(tenant);
        let specs = ddl::specs(&self.catalog, &schema)?;
        let pool = self.owner().await?;
        let mut tx = pool.begin().await?;
        sqlx::query("select pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("sotun:{schema}"))
            .execute(&mut *tx)
            .await?;
        sqlx::query("select set_config('sotun.tenant_id', $1, true)")
            .bind(tenant.to_string())
            .execute(&mut *tx)
            .await?;
        let fail = |what: &str, e: sqlx::Error| {
            Error::new(500, "store.migrate_failed").detail(format!("{what}: {e}"))
        };
        for (what, sql) in [
            ("lock timeout", "set local lock_timeout = '15s'".to_string()),
            // The owner role has no statement timeout of its own; make sure a long backfill or
            // rewrite is not cut by a role/database default.
            (
                "statement timeout",
                "set local statement_timeout = 0".to_string(),
            ),
            (
                "create schema",
                format!("create schema if not exists {}", q(&schema)),
            ),
            (
                "grant schema usage",
                format!("grant usage on schema {} to sotun_app", q(&schema)),
            ),
            (
                "create migrations table",
                format!(
                    "create table if not exists {} (id bigint generated always as identity primary key, app text not null, fingerprint text not null, version text not null, \
                     applied_at timestamptz not null default now(), applied_by text not null default current_user, summary jsonb not null default '{{}}')",
                    qt(&schema, "sotun_migrations")
                ),
            ),
            (
                "grant migrations table",
                format!(
                    "grant select on {} to sotun_app",
                    qt(&schema, "sotun_migrations")
                ),
            ),
        ] {
            sqlx::query(AssertSqlSafe(sql))
                .execute(&mut *tx)
                .await
                .map_err(|e| fail(what, e))?;
        }

        let live = read_live(&mut tx, &schema).await?;
        let manifests = read_manifests(&mut tx, &schema).await?;
        let mut plan = ddl::plan(&schema, &specs, &live, &manifests, &HashMap::new());
        if !plan.probes.is_empty() {
            let mut nonempty: HashMap<String, bool> = HashMap::new();
            for t in &plan.probes {
                let row = sqlx::query(AssertSqlSafe(format!(
                    "select exists(select 1 from {}) as e",
                    qt(&schema, t)
                )))
                .fetch_one(&mut *tx)
                .await?;
                nonempty.insert(t.clone(), row.try_get::<bool, _>("e")?);
            }
            plan = ddl::plan(&schema, &specs, &live, &manifests, &nonempty);
        }

        let mut touched: Vec<String> = vec![];
        let mut done: HashMap<String, Vec<String>> = HashMap::new();
        let mut kept: Vec<(String, String)> = vec![];
        let mut batch: Vec<&ddl::Step> = vec![];
        for s in &plan.steps {
            match s.kind {
                StepKind::Notice => {
                    tracing::warn!(app = %s.app, "{}", s.summary);
                    continue;
                }
                StepKind::Destructive if !allow_destructive => {
                    tracing::warn!(app = %s.app, "skipped destructive step: {}", s.summary);
                    if let Some(t) = &s.drops {
                        kept.push((s.app.clone(), t.clone()));
                    }
                    continue;
                }
                _ => {}
            }
            if dry_run {
                continue;
            }
            batch.push(s);
            if !touched.contains(&s.app) {
                touched.push(s.app.clone());
            }
            done.entry(s.app.clone())
                .or_default()
                .push(s.summary.clone());
        }
        if dry_run {
            tx.rollback().await?;
            return Ok(plan);
        }
        // The steps of one app go to the server as one simple-protocol batch (D-PERF-6): a new
        // workspace runs a few hundred DDL statements, and one round trip per app instead of one
        // prepared statement each makes provisioning several times cheaper. It is the same single
        // transaction, so a failure still rolls every step back; the error names the app, and the
        // database message names the object.
        for chunk in batch.chunk_by(|a, b| a.app == b.app) {
            let sql = chunk
                .iter()
                .map(|s| s.sql.as_str())
                .collect::<Vec<_>>()
                .join(";\n");
            sqlx::raw_sql(AssertSqlSafe(sql))
                .execute(&mut *tx)
                .await
                .map_err(|e| {
                    fail(
                        &format!("{} schema ({} steps)", chunk[0].app, chunk.len()),
                        e,
                    )
                })?;
        }
        // Every app of the catalog carries the current fingerprint after an apply, not only the
        // apps whose tables changed: `ensure` without an owner decides "is this tenant current?"
        // by comparing the latest row of each app with the catalog fingerprint. A row is written
        // only when the app was touched or its latest row is stale, so reruns do not grow the log.
        let latest: HashMap<String, String> = sqlx::query(AssertSqlSafe(format!(
            "select distinct on (app) app, fingerprint from {} order by app, id desc",
            qt(&schema, "sotun_migrations")
        )))
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .filter_map(|r| Some((r.try_get("app").ok()?, r.try_get("fingerprint").ok()?)))
        .collect();
        let record: Vec<String> = self
            .catalog
            .ordered()
            .iter()
            .map(|a| a.app.clone())
            .filter(|app| touched.contains(app) || latest.get(app) != Some(&plan.fingerprint))
            .collect();
        for app in &record {
            let mut tables = plan.manifest.get(app).cloned().unwrap_or_default();
            tables.extend(
                kept.iter()
                    .filter(|(a, _)| a == app)
                    .map(|(_, t)| t.clone()),
            );
            let version = self
                .catalog
                .app(app)
                .map(|a| a.version.clone())
                .unwrap_or_default();
            sqlx::query(AssertSqlSafe(format!(
                "insert into {} (app, fingerprint, version, summary) values ($1, $2, $3, $4)",
                qt(&schema, "sotun_migrations")
            )))
            .bind(app)
            .bind(&plan.fingerprint)
            .bind(version)
            .bind(json!({ "tables": tables, "steps": done.get(app) }))
            .execute(&mut *tx)
            .await?;
        }
        // Inherited fields and roll-ups follow the definitions even when a change needs no DDL
        // (a new `inherit` pair, a roll-up that now sums another field), so they are brought in
        // line on every apply (once per process and tenant); rows already right are not written.
        for sql in self.inherit_backfill_sql(&schema)? {
            sqlx::query(AssertSqlSafe(sql))
                .execute(&mut *tx)
                .await
                .map_err(|e| fail("inherit backfill", e))?;
        }
        for sql in self.rollup_backfill_sql(&schema)? {
            sqlx::query(AssertSqlSafe(sql))
                .execute(&mut *tx)
                .await
                .map_err(|e| fail("roll-up backfill", e))?;
        }
        tx.commit().await?;
        if !touched.is_empty() {
            tracing::info!(%schema, apps = ?touched, "tenant schema migrated");
        }
        Ok(plan)
    }

    /// Make sure the tenant's tables exist, once per process and tenant.
    async fn ensure(&self, p: &Principal) -> Result<(Uuid, String)> {
        let tenant = p.require_tenant()?;
        let schema = schema_name(tenant);
        let is_ready = |s: &Self| {
            s.ready
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&tenant)
        };
        if is_ready(self) {
            return Ok((tenant, schema));
        }
        // Without an owner credential the store only checks (and asks the provisioner); the
        // wait must not hold a gate.
        if self.owner_url.is_none() {
            return self.ensure_delegated(p, tenant, schema).await;
        }
        let gate = self
            .gates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(tenant)
            .or_default()
            .clone();
        let _g = gate.lock().await;
        if is_ready(self) {
            return Ok((tenant, schema));
        }
        self.require_workspace(p, tenant).await?;
        {
            let _slot = self
                .migrations
                .acquire()
                .await
                .map_err(|_| Error::internal())?;
            self.migrate_tenant(tenant, false).await?;
        }
        self.gates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&tenant);
        Ok((tenant, schema))
    }

    /// The caller must see the workspace (RLS), operators excepted.
    async fn require_workspace(&self, p: &Principal, tenant: Uuid) -> Result<()> {
        if p.operator {
            return Ok(());
        }
        let mut tx = sotun_db::begin(&self.pool, p).await?;
        let row = sqlx::query("select exists(select 1 from sotun.tenants where id = $1) as e")
            .bind(tenant)
            .fetch_one(tx.conn())
            .await?;
        if !row.try_get::<bool, _>("e")? {
            return Err(Error::not_found("tenant.not_found"));
        }
        Ok(())
    }

    async fn begin(&self, p: &Principal) -> Result<Tx> {
        sotun_db::begin_with_timeout(&self.pool, p, STATEMENT_TIMEOUT_MS).await
    }

    /// For the operations that only read (no savepoint inside a unit of work).
    async fn begin_read(&self, p: &Principal) -> Result<Tx> {
        sotun_db::begin_read(&self.pool, p, STATEMENT_TIMEOUT_MS).await
    }

    /// Log rows a write changed as a side effect (roll-up totals, inherited fields) as
    /// server-side updates, so a sync client pulls them like any other change (ARC-6).
    async fn record_touched(
        &self,
        tx: &mut Tx,
        schema: &str,
        touched: link::Touched,
    ) -> Result<()> {
        for (m, id, names) in touched {
            if !self.shape(&m, schema)?.model.sync {
                continue;
            }
            sotun_sync::pg::record(tx, &m.app, &m.model, id, ChangeOp::Update, &names, None)
                .await?;
        }
        Ok(())
    }

    fn shape<'a>(&'a self, m: &'a ModelRef, schema: &'a str) -> Result<Shape<'a>> {
        let (app, model) = self.catalog.model(m)?;
        Ok(Shape {
            catalog: &self.catalog,
            schema,
            app,
            model_key: &m.model,
            model,
        })
    }
}

// ----------------------------------------------------------------------------------- live catalog

async fn read_live(conn: &mut PgConnection, schema: &str) -> Result<Live> {
    let mut live = Live::default();
    let rows = sqlx::query(
        "select c.relname::text as t, a.attname::text as c, format_type(a.atttypid, a.atttypmod) as ty, a.attnotnull as nn, pg_get_expr(d.adbin, d.adrelid) as def \
         from pg_class c join pg_namespace n on n.oid = c.relnamespace \
         join pg_attribute a on a.attrelid = c.oid and a.attnum > 0 and not a.attisdropped \
         left join pg_attrdef d on d.adrelid = c.oid and d.adnum = a.attnum \
         where n.nspname::text = $1 and c.relkind = 'r' order by c.relname, a.attnum",
    )
    .bind(schema)
    .fetch_all(&mut *conn)
    .await?;
    for r in &rows {
        let t: String = r.try_get("t")?;
        let c: String = r.try_get("c")?;
        live.tables.entry(t).or_default().cols.insert(
            c,
            LiveCol {
                ty: r.try_get("ty")?,
                not_null: r.try_get("nn")?,
                default: r.try_get("def")?,
            },
        );
    }
    let rows = sqlx::query(
        "select c.relname::text as t, c.relrowsecurity as rls, c.relforcerowsecurity as forced, \
         exists(select 1 from pg_policy p where p.polrelid = c.oid and p.polname = 'tenant_isolation') as pol, \
         (has_table_privilege('sotun_app', c.oid, 'select') and has_table_privilege('sotun_app', c.oid, 'insert') \
          and has_table_privilege('sotun_app', c.oid, 'update') and has_table_privilege('sotun_app', c.oid, 'delete')) as granted \
         from pg_class c join pg_namespace n on n.oid = c.relnamespace where n.nspname::text = $1 and c.relkind = 'r'",
    )
    .bind(schema)
    .fetch_all(&mut *conn)
    .await?;
    for r in &rows {
        let t: String = r.try_get("t")?;
        let e: &mut LiveTable = live.tables.entry(t).or_default();
        e.rls = r.try_get("rls")?;
        e.forced = r.try_get("forced")?;
        e.policy = r.try_get("pol")?;
        e.granted = r.try_get("granted")?;
    }
    let rows = sqlx::query(
        "select c.relname::text as t, k.conname::text as n from pg_constraint k join pg_class c on c.oid = k.conrelid \
         join pg_namespace n on n.oid = c.relnamespace where n.nspname::text = $1 and left(k.conname, 3) = 'sx_'",
    )
    .bind(schema)
    .fetch_all(&mut *conn)
    .await?;
    for r in &rows {
        let t: String = r.try_get("t")?;
        live.tables
            .entry(t)
            .or_default()
            .constraints
            .insert(r.try_get("n")?);
    }
    let rows = sqlx::query("select tablename::text as t, indexname::text as n from pg_indexes where schemaname::text = $1 and left(indexname, 3) = 'sx_'")
        .bind(schema)
        .fetch_all(&mut *conn)
        .await?;
    for r in &rows {
        let t: String = r.try_get("t")?;
        live.tables
            .entry(t)
            .or_default()
            .indexes
            .insert(r.try_get("n")?);
    }
    Ok(live)
}

async fn read_manifests(
    conn: &mut PgConnection,
    schema: &str,
) -> Result<HashMap<String, Vec<String>>> {
    let sql = format!(
        "select distinct on (app) app, summary from {} order by app, id desc",
        qt(schema, "sotun_migrations")
    );
    let rows = sqlx::query(AssertSqlSafe(sql)).fetch_all(conn).await?;
    let mut out = HashMap::new();
    for r in &rows {
        let app: String = r.try_get("app")?;
        let summary: Value = r.try_get("summary")?;
        let tables = summary
            .get("tables")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        out.insert(app, tables);
    }
    Ok(out)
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
            if crate::sql::SYSTEM_COLUMNS.contains(&name.as_str()) {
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

fn rec_of(row: &PgRow) -> Result<Record> {
    match row.try_get::<Value, _>("rec")? {
        Value::Object(m) => Ok(m),
        _ => Err(Error::internal().detail("record expression did not return an object")),
    }
}

/// The `q` condition: the model's `fulltext` fields the caller may read (all of them use the GIN
/// index; a field-masked caller gets the narrower vector and a scan, never a leak through search).
fn fulltext_cond(
    model: &ModelDef,
    a: &Access,
    text: &str,
    binds: &mut Vec<Typed>,
) -> Result<String> {
    if model.fulltext.is_empty() {
        return Err(Error::bad_request("query.no_fulltext")
            .detail("this model has no `fulltext` fields, so `q` is not available"));
    }
    if text.chars().count() > FULLTEXT_MAX_QUERY {
        return Err(Error::bad_request("query.bad_search")
            .detail(format!("`q` is at most {FULLTEXT_MAX_QUERY} characters")));
    }
    let cols: Vec<&str> = model
        .fulltext
        .iter()
        .filter(|f| a.read.as_ref().is_none_or(|r| r.contains(f)))
        .map(String::as_str)
        .collect();
    if cols.is_empty() {
        return Ok("false".into());
    }
    Ok(format!(
        "({})",
        tsquery_cond(&tsvector_expr("r", &cols), binds, text)
    ))
}

/// A `file` field holds the metadata of an uploaded file. Whatever the client sends, only its `id`
/// is trusted: it must name a file of this workspace (RLS hides other workspaces' files), and the
/// stored value is rebuilt from `sotun.files`, so name, type, size and hash cannot be forged.
async fn resolve_files(tx: &mut Tx, model: &ModelDef, input: &mut Record) -> Result<()> {
    let mut errs = vec![];
    for (name, f) in &model.fields {
        if !matches!(f.ty, FieldType::File) {
            continue;
        }
        let Some(v) = input.get(name).filter(|v| !v.is_null()) else {
            continue;
        };
        let path = format!("/fields/{name}");
        let Some(id) = v
            .get("id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            errs.push(
                FieldError::new(
                    &path,
                    "validation.invalid",
                    format!("`{name}` must be a file object with an `id`"),
                )
                .hint("send the JSON object returned by the file upload"),
            );
            continue;
        };
        let row = sqlx::query(
            "select jsonb_build_object('id', id, 'name', name, 'content_type', content_type,              'size', size, 'sha256', sha256,              'created_at', to_char(created_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')) as rec              from sotun.files where id = $1",
        )
        .bind(id)
        .fetch_optional(tx.conn())
        .await?;
        match row {
            Some(r) => {
                input.insert(name.clone(), r.try_get::<Value, _>("rec")?);
            }
            None => errs.push(
                FieldError::new(
                    &path,
                    "validation.ref_missing",
                    format!("`{name}`: no uploaded file with that id"),
                )
                .hint("upload the file first, then send the returned object"),
            ),
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(Error::validation(errs))
    }
}

fn scope_sql(model: &ModelDef, a: &Access, binds: &mut Vec<Typed>) -> Result<Option<String>> {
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

fn uid(binds: &mut Vec<Typed>, id: Uuid) -> String {
    push(binds, Typed::text(&id.to_string(), "uuid"))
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

fn encode_cursor(sig: &str, vals: Value) -> String {
    URL_SAFE_NO_PAD.encode(json!({ "s": sig, "v": vals }).to_string())
}

/// Lock the target row, but only when it is inside the caller's scope. Runs before any link
/// logic (`before_update`, `before_remove`, roll-up parent reads) so a caller who may not touch
/// the row learns nothing about, and takes no locks on, its parents. No version or archive
/// condition on purpose: `miss` still reports those conflicts afterwards.
async fn lock_in_scope(tx: &mut Tx, shape: &Shape<'_>, id: Uuid, a: &Access) -> Result<()> {
    let mut binds: Vec<Typed> = vec![];
    let idp = uid(&mut binds, id);
    let mut wh = format!("r.\"id\" = {idp}");
    if let Some(s) = scope_sql(shape.model, a, &mut binds)? {
        wh.push_str(&format!(" and ({s})"));
    }
    let sql = format!(
        "select 1 as x from {} r where {wh} for update",
        shape.table()
    );
    let row = apply(sqlx::query(AssertSqlSafe(sql)), &binds)
        .fetch_optional(tx.conn())
        .await?;
    row.map(|_| ())
        .ok_or_else(|| Error::not_found("record.not_found"))
}

/// One record by id, inside the caller's scope, as the output record.
async fn read_one(
    tx: &mut Tx,
    shape: &Shape<'_>,
    id: Uuid,
    a: &Access,
    fields: &[&str],
) -> Result<Option<Record>> {
    let mut binds: Vec<Typed> = vec![];
    let idp = uid(&mut binds, id);
    let mut wh = format!("r.\"id\" = {idp}");
    if let Some(s) = scope_sql(shape.model, a, &mut binds)? {
        wh.push_str(&format!(" and ({s})"));
    }
    let sql = format!(
        "select {} as rec from {} r where {wh}",
        shape.record_expr(fields),
        shape.table()
    );
    let row = apply(sqlx::query(AssertSqlSafe(sql)), &binds)
        .fetch_optional(tx.conn())
        .await?;
    row.as_ref().map(rec_of).transpose()
}

/// Why a conditional write touched no row.
async fn miss(
    tx: &mut Tx,
    shape: &Shape<'_>,
    id: Uuid,
    a: &Access,
    version: Option<i64>,
    want_archived: Option<bool>,
) -> Error {
    let mut binds: Vec<Typed> = vec![];
    let idp = uid(&mut binds, id);
    let mut wh = format!("r.\"id\" = {idp}");
    match scope_sql(shape.model, a, &mut binds) {
        Ok(Some(s)) => wh.push_str(&format!(" and ({s})")),
        Ok(None) => {}
        Err(e) => return e,
    }
    let sql = format!(
        "select r.\"version\" as v, (r.\"archived_at\" is not null) as arch from {} r where {wh}",
        shape.table()
    );
    let row = match apply(sqlx::query(AssertSqlSafe(sql)), &binds)
        .fetch_optional(tx.conn())
        .await
    {
        Ok(r) => r,
        Err(e) => return e.into(),
    };
    let Some(row) = row else {
        return Error::not_found("record.not_found");
    };
    let (Ok(v), Ok(arch)) = (row.try_get::<i64, _>("v"), row.try_get::<bool, _>("arch")) else {
        return Error::internal();
    };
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

async fn write_m2m(
    tx: &mut Tx,
    shape: &Shape<'_>,
    id: Uuid,
    field: &str,
    ids: &[Uuid],
) -> Result<()> {
    let j = qt(
        shape.schema,
        &join_table(&shape.app.app, shape.model_key, field),
    );
    sqlx::query(AssertSqlSafe(format!(
        "delete from {j} where \"left_id\" = $1"
    )))
    .bind(id)
    .execute(tx.conn())
    .await?;
    if !ids.is_empty() {
        sqlx::query(AssertSqlSafe(format!(
            "insert into {j} (\"left_id\", \"right_id\") select $1, x from unnest($2::uuid[]) x"
        )))
        .bind(id)
        .bind(ids.to_vec())
        .execute(tx.conn())
        .await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn audit(
    tx: &mut Tx,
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
    let action = format!("{}.{}.{verb}", m.app, m.model);
    let target = format!("{}.{}:{id}", m.app, m.model);
    sotun_db::audit(
        tx,
        a.door,
        &action,
        Some(&target),
        match changes {
            Some(c) => json!({ "fields": names, "changes": c }),
            None => json!({ "fields": names }),
        },
        a.request_id.as_deref(),
    )
    .await
}

/// Append the change-log entry of a write (same transaction as the write). Only `sync: true`
/// models are logged; the others never take the workspace `sync_state` lock.
async fn record_change(
    tx: &mut Tx,
    m: &ModelRef,
    model: &ModelDef,
    id: Uuid,
    op: ChangeOp,
    names: &[String],
    a: &Access,
) -> Result<()> {
    if !model.sync {
        return Ok(());
    }
    sotun_sync::pg::record(tx, &m.app, &m.model, id, op, names, a.stamp.as_ref())
        .await
        .map(|_| ())
}

fn out_of_scope() -> Error {
    Error::forbidden("forbidden.scope").detail("the record is outside the rows you may access")
}

// ----------------------------------------------------------------------------------- operations

impl PgStore {
    async fn list_impl(&self, p: &Principal, m: &ModelRef, q: &Query, a: &Access) -> Result<Page> {
        let (_, schema) = self.ensure(p).await?;
        let shape = self.shape(m, &schema)?;
        let model = shape.model;
        let limit = q.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
        let fields = out_fields(model, a, q.fields.as_deref(), false)?;
        let keys = resolve_sort(model, a, &q.sort)?;
        let sig = sort_sig(&keys);

        let mut binds: Vec<Typed> = vec![];
        let mut conds: Vec<String> = vec![];
        if !q.include_archived {
            conds.push("r.\"archived_at\" is null".into());
        }
        if let Some(s) = scope_sql(model, a, &mut binds)? {
            conds.push(format!("({s})"));
        }
        if let Some(f) = &q.filter {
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
        if let Some(t) = q.text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            conds.push(fulltext_cond(model, a, t, &mut binds)?);
        }
        if let Some(c) = &q.cursor {
            let vals = decode_cursor(c, &sig)?;
            conds.push(keyset(&keys, &vals, &mut binds, model)?);
        }
        let wh = if conds.is_empty() {
            String::new()
        } else {
            format!(" where {}", conds.join(" and "))
        };
        let order = keys
            .iter()
            .map(SortKey::order_sql)
            .collect::<Vec<_>>()
            .join(", ");
        let cur = keys
            .iter()
            .map(SortKey::value_expr)
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "select {} as rec, jsonb_build_array({cur}) as cur from {} r{wh} order by {order} limit {}",
            shape.record_expr(&fields),
            shape.table(),
            limit + 1
        );
        let mut tx = self.begin_read(p).await?;
        let rows = apply(sqlx::query(AssertSqlSafe(sql)), &binds)
            .fetch_all(tx.conn())
            .await?;
        let mut items: Vec<Record> = Vec::with_capacity(rows.len().min(limit));
        let mut next_cursor = None;
        for (i, row) in rows.iter().enumerate() {
            if i == limit {
                break;
            }
            items.push(rec_of(row)?);
            if i + 1 == limit && rows.len() > limit {
                next_cursor = Some(encode_cursor(&sig, row.try_get::<Value, _>("cur")?));
            }
        }
        Ok(Page { items, next_cursor })
    }

    async fn get_impl(&self, p: &Principal, m: &ModelRef, id: Uuid, a: &Access) -> Result<Record> {
        let (_, schema) = self.ensure(p).await?;
        let shape = self.shape(m, &schema)?;
        let fields = out_fields(shape.model, a, None, true)?;
        let mut tx = self.begin_read(p).await?;
        read_one(&mut tx, &shape, id, a, &fields)
            .await?
            .ok_or_else(|| Error::not_found("record.not_found"))
    }

    async fn create_impl(
        &self,
        p: &Principal,
        m: &ModelRef,
        input: &Record,
        a: &Access,
    ) -> Result<Record> {
        let (_, schema) = self.ensure(p).await?;
        let shape = self.shape(m, &schema)?;
        let model = shape.model;
        let mut tx = self.begin(p).await?;
        let mut input = input.clone();
        let mut engine = a.engine_fields.clone();
        resolve_files(&mut tx, model, &mut input).await?;
        link::before_create(self, &mut tx, &schema, &shape, &mut input, &mut engine).await?;
        let prep = prepare(model, &input, true, a.write.as_deref(), &engine)?;
        let fields = out_fields(model, a, None, true)?;
        let id = a
            .stamp
            .as_ref()
            .and_then(|s| s.record_id)
            .unwrap_or_else(Uuid::now_v7);
        let mut binds: Vec<Typed> = vec![];
        let mut cols = vec![q("id")];
        let mut vals = vec![uid(&mut binds, id)];
        for (c, t) in prep.cols {
            cols.push(q(&c));
            vals.push(push(&mut binds, t));
        }
        let sql = format!(
            "insert into {} ({}) values ({})",
            shape.table(),
            cols.join(", "),
            vals.join(", ")
        );
        apply(sqlx::query(AssertSqlSafe(sql)), &binds)
            .execute(tx.conn())
            .await
            .map_err(|e| write_error(&shape, e))?;
        for (field, ids) in &prep.m2m {
            write_m2m(&mut tx, &shape, id, field, ids).await?;
        }
        let parents = link::rollup_parents(self, &mut tx, &shape, m, id).await?;
        let touched = link::settle(self, &mut tx, &schema, m, parents).await?;
        let rec = read_one(&mut tx, &shape, id, a, &fields)
            .await?
            .ok_or_else(out_of_scope)?;
        audit(&mut tx, m, model, a, "create", id, &prep.names, None).await?;
        record_change(&mut tx, m, model, id, ChangeOp::Create, &prep.names, a).await?;
        self.record_touched(&mut tx, &schema, touched).await?;
        tx.commit().await?;
        Ok(rec)
    }

    async fn update_impl(
        &self,
        p: &Principal,
        m: &ModelRef,
        id: Uuid,
        version: i64,
        patch: &Record,
        a: &Access,
    ) -> Result<Record> {
        let (_, schema) = self.ensure(p).await?;
        let shape = self.shape(m, &schema)?;
        let mut tx = self.begin(p).await?;
        lock_in_scope(&mut tx, &shape, id, a).await?;
        let rec = self
            .update_locked(&mut tx, &schema, m, id, version, patch, a)
            .await?;
        tx.commit().await?;
        Ok(rec)
    }

    /// The body of an update, on a row the caller has locked in `tx`.
    #[allow(clippy::too_many_arguments)]
    async fn update_locked(
        &self,
        tx: &mut Tx,
        schema: &str,
        m: &ModelRef,
        id: Uuid,
        version: i64,
        patch: &Record,
        a: &Access,
    ) -> Result<Record> {
        let shape = self.shape(m, schema)?;
        let model = shape.model;
        let mut patch = patch.clone();
        resolve_files(tx, model, &mut patch).await?;
        let patch = &patch;
        let extra = link::before_update(self, tx, schema, &shape, id, patch).await?;
        let mut engine = a.engine_fields.clone();
        engine.extend(extra);
        let prep = prepare(model, patch, false, a.write.as_deref(), &engine)?;
        if prep.cols.is_empty() && prep.m2m.is_empty() {
            return Err(Error::unprocessable("validation.empty")
                .detail("the patch has no fields to change"));
        }
        let fields = out_fields(model, a, None, true)?;
        let mut binds: Vec<Typed> = vec![];
        let mut sets: Vec<String> = vec![];
        for (c, t) in prep.cols {
            let ph = push(&mut binds, t);
            sets.push(format!("{} = {ph}", q(&c)));
        }
        sets.push("\"version\" = r.\"version\" + 1".into());
        sets.push("\"updated_at\" = now()".into());
        sets.push("\"updated_by\" = sotun.uid()".into());
        let idp = uid(&mut binds, id);
        let vp = push(&mut binds, Typed::int(version));
        let mut wh =
            format!("r.\"id\" = {idp} and r.\"version\" = {vp} and r.\"archived_at\" is null");
        if let Some(s) = scope_sql(model, a, &mut binds)? {
            wh.push_str(&format!(" and ({s})"));
        }
        let sql = format!(
            "update {} as r set {} where {wh}",
            shape.table(),
            sets.join(", ")
        );
        let valued = crate::audit_value_names(model, &prep.names);
        let before = if valued.is_empty() {
            None
        } else {
            // the lock keeps the old values true until this write commits
            lock_in_scope(tx, &shape, id, a).await?;
            read_one(tx, &shape, id, a, &valued).await?
        };
        let mut parents = link::rollup_parents(self, tx, &shape, m, id).await?;
        let done = apply(sqlx::query(AssertSqlSafe(sql)), &binds)
            .execute(tx.conn())
            .await
            .map_err(|e| write_error(&shape, e))?;
        if done.rows_affected() == 0 {
            return Err(miss(tx, &shape, id, a, Some(version), Some(false)).await);
        }
        for (field, ids) in &prep.m2m {
            write_m2m(tx, &shape, id, field, ids).await?;
        }
        parents.extend(link::rollup_parents(self, tx, &shape, m, id).await?);
        let mut touched = link::settle(self, tx, schema, m, parents).await?;
        touched.extend(link::propagate(self, tx, schema, m, id, &prep.names).await?);
        let rec = read_one(tx, &shape, id, a, &fields)
            .await?
            .ok_or_else(out_of_scope)?;
        let changes = match &before {
            Some(before) => read_one(tx, &shape, id, a, &valued)
                .await?
                .and_then(|after| crate::audit_changes(&valued, before, &after)),
            None => None,
        };
        audit(tx, m, model, a, "update", id, &prep.names, changes).await?;
        record_change(tx, m, model, id, ChangeOp::Update, &prep.names, a).await?;
        self.record_touched(tx, schema, touched).await?;
        Ok(rec)
    }

    async fn increment_impl(
        &self,
        p: &Principal,
        m: &ModelRef,
        id: Uuid,
        field: &str,
        by: i64,
        a: &Access,
    ) -> Result<Record> {
        let (_, schema) = self.ensure(p).await?;
        let shape = self.shape(m, &schema)?;
        let mut tx = self.begin(p).await?;
        // the lock holds from this read to the end of the transaction
        lock_in_scope(&mut tx, &shape, id, a).await?;
        let fields = out_fields(shape.model, a, None, true)?;
        let current = read_one(&mut tx, &shape, id, a, &fields)
            .await?
            .ok_or_else(|| Error::not_found("record.not_found"))?;
        let (version, patch) = crate::counter_patch(shape.model, &current, field, by)?;
        let rec = self
            .update_locked(&mut tx, &schema, m, id, version, &patch, a)
            .await?;
        tx.commit().await?;
        Ok(rec)
    }

    async fn delete_impl(
        &self,
        p: &Principal,
        m: &ModelRef,
        id: Uuid,
        version: i64,
        a: &Access,
    ) -> Result<Record> {
        let (_, schema) = self.ensure(p).await?;
        let shape = self.shape(m, &schema)?;
        let model = shape.model;
        let fields = out_fields(model, a, None, true)?;
        let mut tx = self.begin(p).await?;
        let before = read_one(&mut tx, &shape, id, a, &fields)
            .await?
            .ok_or_else(|| Error::not_found("record.not_found"))?;
        link::before_remove(self, &mut tx, &schema, &shape, id).await?;
        let parents = link::rollup_parents(self, &mut tx, &shape, m, id).await?;
        let mut binds: Vec<Typed> = vec![];
        let idp = uid(&mut binds, id);
        let vp = push(&mut binds, Typed::int(version));
        let mut wh = format!("r.\"id\" = {idp} and r.\"version\" = {vp}");
        if model.archive {
            wh.push_str(" and r.\"archived_at\" is null");
        }
        if let Some(s) = scope_sql(model, a, &mut binds)? {
            wh.push_str(&format!(" and ({s})"));
        }
        let sql = if model.archive {
            format!(
                "update {} as r set \"archived_at\" = now(), \"version\" = r.\"version\" + 1, \"updated_at\" = now(), \"updated_by\" = sotun.uid() where {wh}",
                shape.table()
            )
        } else {
            format!("delete from {} as r where {wh}", shape.table())
        };
        let done = apply(sqlx::query(AssertSqlSafe(sql)), &binds)
            .execute(tx.conn())
            .await?;
        if done.rows_affected() == 0 {
            return Err(miss(
                &mut tx,
                &shape,
                id,
                a,
                Some(version),
                model.archive.then_some(false),
            )
            .await);
        }
        let touched = link::settle(self, &mut tx, &schema, m, parents).await?;
        audit(&mut tx, m, model, a, "delete", id, &[], None).await?;
        record_change(&mut tx, m, model, id, ChangeOp::Delete, &[], a).await?;
        self.record_touched(&mut tx, &schema, touched).await?;
        tx.commit().await?;
        Ok(before)
    }

    async fn restore_impl(
        &self,
        p: &Principal,
        m: &ModelRef,
        id: Uuid,
        a: &Access,
    ) -> Result<Record> {
        let (_, schema) = self.ensure(p).await?;
        let shape = self.shape(m, &schema)?;
        let model = shape.model;
        if !model.archive {
            return Err(Error::unprocessable("model.not_archivable").detail(format!(
                "`{}` does not archive records, so there is nothing to restore",
                m.label()
            )));
        }
        let fields = out_fields(model, a, None, true)?;
        let mut binds: Vec<Typed> = vec![];
        let idp = uid(&mut binds, id);
        let mut wh = format!("r.\"id\" = {idp} and r.\"archived_at\" is not null");
        if let Some(s) = scope_sql(model, a, &mut binds)? {
            wh.push_str(&format!(" and ({s})"));
        }
        let sql = format!(
            "update {} as r set \"archived_at\" = null, \"version\" = r.\"version\" + 1, \"updated_at\" = now(), \"updated_by\" = sotun.uid() where {wh}",
            shape.table()
        );
        let mut tx = self.begin(p).await?;
        lock_in_scope(&mut tx, &shape, id, a).await?;
        link::before_remove(self, &mut tx, &schema, &shape, id).await?;
        let done = apply(sqlx::query(AssertSqlSafe(sql)), &binds)
            .execute(tx.conn())
            .await?;
        if done.rows_affected() == 0 {
            return Err(miss(&mut tx, &shape, id, a, None, Some(true)).await);
        }
        let parents = link::rollup_parents(self, &mut tx, &shape, m, id).await?;
        let touched = link::settle(self, &mut tx, &schema, m, parents).await?;
        let rec = read_one(&mut tx, &shape, id, a, &fields)
            .await?
            .ok_or_else(out_of_scope)?;
        audit(&mut tx, m, model, a, "restore", id, &[], None).await?;
        record_change(&mut tx, m, model, id, ChangeOp::Restore, &[], a).await?;
        self.record_touched(&mut tx, &schema, touched).await?;
        tx.commit().await?;
        Ok(rec)
    }
}

impl RecordStore for PgStore {
    fn prepare<'a>(&'a self, p: &'a Principal) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move { self.ensure(p).await.map(drop) })
    }
    fn list<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        q: &'a Query,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Page>> {
        Box::pin(self.list_impl(p, m, q, a))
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
        Box::pin(self.create_impl(p, m, input, a))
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
        Box::pin(self.update_impl(p, m, id, version, patch, a))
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
        Box::pin(self.increment_impl(p, m, id, field, by, a))
    }
    fn delete<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        id: Uuid,
        version: i64,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Record>> {
        Box::pin(self.delete_impl(p, m, id, version, a))
    }
    fn restore<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        id: Uuid,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Record>> {
        Box::pin(self.restore_impl(p, m, id, a))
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
        Box::pin(self.tenant_schemas())
    }
}

/// A failed insert or update, told in the definition's own words. A violated `constraints:` check
/// answers 422 `validation.failed` with the YAML `message` (English); a duplicate unique value
/// answers 409 `conflict.duplicate` naming the field(s). Anything else goes through the generic
/// mapping, which never returns raw Postgres text (it names internal relations).
fn write_error(shape: &Shape<'_>, e: sqlx::Error) -> Error {
    let Some(db) = e.as_database_error() else {
        return e.into();
    };
    let (Some(code), Some(name)) = (db.code(), db.constraint()) else {
        return e.into();
    };
    let table = shape.app.table_name(shape.model_key);
    let m = shape.model;
    match &*code {
        "23514" => {
            if let Some(c) = m
                .constraints
                .iter()
                .find(|c| obj_name_is(name, "c", &table, &c.name))
            {
                let msg = c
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
                        msg,
                    )
                    .hint("change the values so the rule holds, then send the record again"),
                ]);
            }
        }
        "23505" => {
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
            if let Some(cols) = keys
                .iter()
                .find(|cols| obj_name_is(name, "u", &table, &cols.join(",")))
            {
                return Error::conflict("conflict.duplicate")
                    .detail(format!(
                        "a record with the same value of {} already exists",
                        cols.iter()
                            .map(|c| format!("`{c}`"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                    .with_errors(
                        cols.iter()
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
    e.into()
}
