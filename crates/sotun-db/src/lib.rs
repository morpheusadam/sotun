//! # sotun-db
//!
//! - [`connect`]: a `PgPool` for a URL; every connection gets `statement_timeout`,
//!   `idle_in_transaction_session_timeout` and `lock_timeout` ([`DbTimeouts`]).
//! - [`migrate`]: runs `migrations/*.sql` (embedded at compile time) with the owner role.
//! - [`begin`]: a transaction scoped to a principal. It sets the transaction-local settings
//!   `sotun.user_id` and `sotun.tenant_id`, which every RLS policy reads through the SQL helpers
//!   `sotun.uid()` and `sotun.tid()`. Runtime code always uses the `sotun_app` role (no
//!   BYPASSRLS), so a missing scope returns no rows instead of other tenants' rows.

use sqlx_core::transaction::TransactionManager;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::{Mutex, OwnedMutexGuard};

type Manager = <Postgres as sqlx::Database>::TransactionManager;

use std::str::FromStr;
use std::time::Duration;

use sotun_types::Error;
use sotun_types::{Principal, Result};
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPoolOptions};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

pub use sqlx;

/// Session timeouts every connection of a pool carries (SEC-7). The store's own transactions set
/// a tighter `statement_timeout` on top; these guard every other caller (auth, tenancy, jobs,
/// realtime, ...), so one stuck query cannot hold a pooled connection or a lock forever.
///
/// Values are Postgres durations (`15s`, `500ms`, `1min`); `0` disables one. Override with
/// `SOTUN_DB_STATEMENT_TIMEOUT`, `SOTUN_DB_IDLE_IN_TRANSACTION_TIMEOUT` and
/// `SOTUN_DB_LOCK_TIMEOUT`; an invalid value is ignored (the default stays).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbTimeouts {
    pub statement: String,
    pub idle_in_transaction: String,
    pub lock: String,
}

impl Default for DbTimeouts {
    fn default() -> Self {
        Self {
            statement: "15s".into(),
            idle_in_transaction: "30s".into(),
            lock: "5s".into(),
        }
    }
}

/// `<digits>` or `<digits><ms|s|min|h|d>`: nothing else may reach the startup `options`
/// string, where a space would start another `-c` setting.
fn valid_duration(v: &str) -> bool {
    let digits = v.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && matches!(&v[digits..], "" | "ms" | "s" | "min" | "h" | "d")
}

impl DbTimeouts {
    /// The defaults with the `SOTUN_DB_*_TIMEOUT` overrides applied.
    pub fn from_env() -> Self {
        let mut t = Self::default();
        let pick = |name: &str, slot: &mut String| {
            if let Ok(v) = std::env::var(name) {
                let v = v.trim();
                if valid_duration(v) {
                    *slot = v.to_string();
                } else if !v.is_empty() {
                    tracing::warn!(
                        var = name,
                        "ignoring invalid duration (use e.g. 15s, 500ms)"
                    );
                }
            }
        };
        pick("SOTUN_DB_STATEMENT_TIMEOUT", &mut t.statement);
        pick(
            "SOTUN_DB_IDLE_IN_TRANSACTION_TIMEOUT",
            &mut t.idle_in_transaction,
        );
        pick("SOTUN_DB_LOCK_TIMEOUT", &mut t.lock);
        t
    }
}

/// A pool for `url` whose connections carry the [`DbTimeouts`] from the environment.
pub async fn connect(url: &str, max_connections: u32) -> Result<PgPool> {
    connect_with(url, max_connections, &DbTimeouts::from_env()).await
}

/// Like [`connect`] with explicit timeouts.
pub async fn connect_with(url: &str, max_connections: u32, t: &DbTimeouts) -> Result<PgPool> {
    let opts = PgConnectOptions::from_str(url)?.options([
        ("statement_timeout", t.statement.as_str()),
        (
            "idle_in_transaction_session_timeout",
            t.idle_in_transaction.as_str(),
        ),
        ("lock_timeout", t.lock.as_str()),
    ]);
    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(opts)
        .await?;
    Ok(pool)
}

/// Apply pending migrations. Call with the owner pool (`SOTUN_OWNER_DATABASE_URL`).
///
/// Runs on one connection with `statement_timeout = 0`: a long platform migration (index build,
/// backfill) must not be cut by the runtime limit. The setting is reset afterwards so the
/// connection goes back to the pool with the normal timeout.
pub async fn migrate(owner_pool: &PgPool) -> Result<()> {
    migrate_with(owner_pool, &migrator()).await
}

include!(concat!(env!("OUT_DIR"), "/migrations.rs"));

/// The platform migrations, embedded at build time by `build.rs` (D-PERF-3). Same versions,
/// descriptions and checksums as `sqlx::migrate!` produced, without its proc-macro.
pub fn migrator() -> sqlx::migrate::Migrator {
    use sqlx::migrate::{Migration, MigrationType, Migrator};
    Migrator::with_migrations(
        MIGRATIONS
            .iter()
            .map(|&(version, description, sql)| {
                Migration::new(
                    version,
                    std::borrow::Cow::Borrowed(description),
                    MigrationType::Simple,
                    sqlx::SqlStr::from_static(sql),
                    sql.starts_with("-- no-transaction"),
                )
            })
            .collect(),
    )
}

/// [`migrate`] with an explicit migrator (tests).
pub async fn migrate_with(owner_pool: &PgPool, migrator: &sqlx::migrate::Migrator) -> Result<()> {
    let mut conn = owner_pool.acquire().await?;
    // A migration may run long (no statement timeout) and a second instance waits for its
    // advisory lock: the pool's short `lock_timeout` would abort that wait, so widen it too.
    for s in ["set statement_timeout = 0", "set lock_timeout = '10min'"] {
        sqlx::query(s).execute(&mut *conn).await?;
    }
    let run = migrator.run(&mut *conn).await;
    let mut reset_failed = false;
    for s in ["reset statement_timeout", "reset lock_timeout"] {
        reset_failed |= sqlx::query(s).execute(&mut *conn).await.is_err();
    }
    if reset_failed {
        conn.close_on_drop(); // never hand back a connection without a timeout
    }
    run.map_err(|e| {
        tracing::error!(error = %e, "migration failed");
        sotun_types::Error::internal().detail(format!("migration failed: {e}"))
    })
}

/// A transaction carrying the RLS scope. Drop without `commit` = rollback.
///
/// Inside a [`unit`] it is a view of the unit's one transaction: a savepoint for a writer, nothing
/// at all for a reader ([`begin_read`]).
pub struct Tx {
    inner: Inner,
    pub user_id: Option<Uuid>,
    pub tenant_id: Option<Uuid>,
}

enum Inner {
    Own(Transaction<'static, Postgres>),
    Joined(Joined),
}

type Shared = Arc<Mutex<Transaction<'static, Postgres>>>;

struct Joined {
    conn: OwnedMutexGuard<Transaction<'static, Postgres>>,
    /// A savepoint is open and neither released nor rolled back yet.
    savepoint: bool,
}

impl Drop for Joined {
    fn drop(&mut self) {
        if self.savepoint {
            // queued; it runs before the next statement on this connection
            Manager::start_rollback(&mut self.conn);
        }
    }
}

impl Tx {
    pub fn conn(&mut self) -> &mut PgConnection {
        match &mut self.inner {
            Inner::Own(t) => t,
            Inner::Joined(j) => &mut j.conn,
        }
    }
    pub async fn commit(self) -> Result<()> {
        match self.inner {
            Inner::Own(t) => t.commit().await?,
            Inner::Joined(mut j) => {
                if j.savepoint {
                    Manager::commit(&mut j.conn).await?;
                    j.savepoint = false;
                }
            }
        }
        Ok(())
    }
    /// Switch the active tenant inside the same transaction (after a membership check).
    pub async fn scope_tenant(&mut self, tenant_id: Uuid) -> Result<()> {
        if matches!(self.inner, Inner::Joined(_)) && self.tenant_id != Some(tenant_id) {
            return Err(Error::internal().detail("a unit of work cannot change its workspace"));
        }
        set(self.conn(), "sotun.tenant_id", &tenant_id.to_string()).await?;
        self.tenant_id = Some(tenant_id);
        Ok(())
    }
    /// Set any other transaction-local setting (e.g. `sotun.invite_hash`).
    pub async fn set_local(&mut self, key: &str, value: &str) -> Result<()> {
        set(self.conn(), key, value).await
    }
}

// ------------------------------------------------------------------------------- unit of work

struct Unit {
    tx: Shared,
    options: Arc<PgConnectOptions>,
    user_id: Option<Uuid>,
    tenant_id: Option<Uuid>,
}

impl Unit {
    fn covers(&self, pool: &PgPool, user_id: Option<Uuid>, tenant_id: Option<Uuid>) -> bool {
        self.user_id == user_id
            && self.tenant_id == tenant_id
            && Arc::ptr_eq(&self.options, &pool.connect_options())
    }

    /// The unit's connection. A second live [`Tx`] in the same unit would wait for itself, so it
    /// is an error instead.
    fn lock(&self) -> Result<OwnedMutexGuard<Transaction<'static, Postgres>>> {
        self.tx.clone().try_lock_owned().map_err(|_| {
            Error::internal().detail("a unit of work runs one database operation at a time")
        })
    }
}

tokio::task_local! {
    static UNIT: Arc<Unit>;
}

/// True inside [`unit`] (on the same task).
pub fn in_unit() -> bool {
    UNIT.try_with(|_| ()).is_ok()
}

/// Run `work` as one unit of work: every transaction that `work` begins on `pool` with the same
/// user and workspace joins one database transaction, which commits once when `work` returns `Ok`
/// and rolls back when it returns `Err` (D-UOW-1).
///
/// - A joined writer is a savepoint, so a refused write (a duplicate, a stale version) can be
///   handled and the unit carries on.
/// - The unit is bound to the current task: a spawned task uses its own transactions.
/// - Another scope or pool (a lookup without a workspace) uses its own connection as before.
/// - A unit inside a unit is a savepoint of the outer one.
///
/// Apps call `sotun_engine::unit`, which also holds back events until the commit.
pub async fn unit<T>(
    pool: &PgPool,
    p: &Principal,
    timeout_ms: u32,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    if let Ok(outer) = UNIT.try_with(Arc::clone) {
        if !outer.covers(pool, p.user_id, p.tenant_id) {
            return Err(Error::internal().detail("a nested unit of work must keep its scope"));
        }
        Manager::begin(&mut *outer.lock()?, None).await?;
        let out = Box::pin(work).await;
        let mut conn = outer.lock()?;
        match &out {
            Ok(_) => Manager::commit(&mut conn).await?,
            Err(_) => Manager::rollback(&mut conn).await?,
        }
        return out;
    }
    let tx = open(pool, p.user_id, p.tenant_id, Some(timeout_ms)).await?;
    let u = Arc::new(Unit {
        tx: Arc::new(Mutex::new(tx)),
        options: pool.connect_options(),
        user_id: p.user_id,
        tenant_id: p.tenant_id,
    });
    let out = UNIT.scope(u.clone(), Box::pin(work)).await;
    let mut tx = Arc::into_inner(u)
        .and_then(|u| Arc::into_inner(u.tx))
        .ok_or_else(|| Error::internal().detail("a transaction outlived its unit of work"))?
        .into_inner();
    match out {
        Ok(v) => {
            // PostgreSQL answers COMMIT on an aborted transaction with a silent rollback; a
            // statement first turns a swallowed SQL error into a real one
            sqlx::query("select 1").execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(v)
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}

async fn set(conn: &mut PgConnection, key: &str, value: &str) -> Result<()> {
    sqlx::query("select set_config($1, $2, true)")
        .bind(key)
        .bind(value)
        .execute(conn)
        .await?;
    Ok(())
}

/// Begin a transaction scoped to the principal's user and tenant.
pub async fn begin(pool: &PgPool, p: &Principal) -> Result<Tx> {
    begin_scoped(pool, p.user_id, p.tenant_id).await
}

pub async fn begin_scoped(
    pool: &PgPool,
    user_id: Option<Uuid>,
    tenant_id: Option<Uuid>,
) -> Result<Tx> {
    begin_inner(pool, user_id, tenant_id, None, true).await
}

/// [`begin`] plus a transaction-local `statement_timeout` (milliseconds), set in the same round
/// trip as the scope.
pub async fn begin_with_timeout(pool: &PgPool, p: &Principal, timeout_ms: u32) -> Result<Tx> {
    begin_inner(pool, p.user_id, p.tenant_id, Some(timeout_ms), true).await
}

/// [`begin_with_timeout`] for a caller that only reads: inside a [`unit`] it costs no round trip.
pub async fn begin_read(pool: &PgPool, p: &Principal, timeout_ms: u32) -> Result<Tx> {
    begin_inner(pool, p.user_id, p.tenant_id, Some(timeout_ms), false).await
}

/// `BEGIN` and the transaction-local scope in one simple-query round trip (D-PERF-1). The values
/// are inlined: they are only ever a `Uuid`'s canonical text and an integer, so no quoting is
/// needed and no caller text reaches the SQL. `set_config(.., true)` keeps them local to this
/// transaction, so a pooled connection never carries one request's scope into the next.
async fn open(
    pool: &PgPool,
    user_id: Option<Uuid>,
    tenant_id: Option<Uuid>,
    timeout_ms: Option<u32>,
) -> Result<Transaction<'static, Postgres>> {
    let mut sql = String::with_capacity(200);
    sql.push_str("BEGIN; SELECT set_config('sotun.user_id', '");
    if let Some(u) = user_id {
        sql.push_str(&u.hyphenated().to_string());
    }
    sql.push_str("', true), set_config('sotun.tenant_id', '");
    if let Some(t) = tenant_id {
        sql.push_str(&t.hyphenated().to_string());
    }
    sql.push_str("', true)");
    if let Some(ms) = timeout_ms {
        sql.push_str(&format!(", set_config('statement_timeout', '{ms}', true)"));
    }
    Ok(pool.begin_with(sqlx::AssertSqlSafe(sql)).await?)
}

/// A new transaction, or a view of the surrounding [`unit`] when it has the same scope.
async fn begin_inner(
    pool: &PgPool,
    user_id: Option<Uuid>,
    tenant_id: Option<Uuid>,
    timeout_ms: Option<u32>,
    write: bool,
) -> Result<Tx> {
    let joined = UNIT
        .try_with(|u| u.covers(pool, user_id, tenant_id).then(|| u.lock()))
        .ok()
        .flatten();
    let inner = match joined {
        Some(conn) => {
            let mut conn = conn?;
            if write {
                Manager::begin(&mut conn, None).await?;
            }
            Inner::Joined(Joined {
                conn,
                savepoint: write,
            })
        }
        None => Inner::Own(open(pool, user_id, tenant_id, timeout_ms).await?),
    };
    Ok(Tx {
        inner,
        user_id,
        tenant_id,
    })
}

/// Liveness probe used by `/healthz`.
pub async fn ping(pool: &PgPool) -> Result<()> {
    sqlx::query("select 1").execute(pool).await?;
    Ok(())
}

/// One audit row inside the caller's transaction (so it commits or rolls back with the change).
/// `action` is a capability id or `<area>.<verb>`; `target` e.g. `crm.lead:0193...`.
pub async fn audit(
    tx: &mut Tx,
    door: sotun_types::Door,
    action: &str,
    target: Option<&str>,
    data: serde_json::Value,
    request_id: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "insert into sotun.audit_log (tenant_id, user_id, door, action, target, data, request_id)
         values (sotun.tid(), sotun.uid(), $1, $2, $3, $4, $5)",
    )
    .bind(door.as_str())
    .bind(action)
    .bind(target)
    .bind(data)
    .bind(request_id)
    .execute(tx.conn())
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::valid_duration;

    #[test]
    fn durations_must_be_a_number_with_an_optional_unit() {
        for ok in ["0", "15s", "500ms", "1min", "2h", "1d"] {
            assert!(valid_duration(ok), "{ok}");
        }
        // anything else could smuggle a second `-c` setting into the startup options
        for bad in [
            "",
            "s",
            "15 s",
            "15s -c search_path=x",
            "-1",
            "1.5s",
            "15S",
            "15sec",
            "١٥s",
        ] {
            assert!(!valid_duration(bad), "{bad}");
        }
    }
}
