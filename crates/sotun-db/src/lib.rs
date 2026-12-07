//! # sotun-db
//!
//! - [`connect`]: a `PgPool` for a URL.
//! - [`migrate`]: runs `migrations/*.sql` (embedded at compile time) with the owner role.
//! - [`begin`]: a transaction scoped to a principal. It sets the transaction-local settings
//!   `sotun.user_id` and `sotun.tenant_id`, which every RLS policy reads through the SQL helpers
//!   `sotun.uid()` and `sotun.tid()`. Runtime code always uses the `sotun_app` role (no
//!   BYPASSRLS), so a missing scope returns no rows instead of other tenants' rows.

use std::time::Duration;

use sotun_types::{Principal, Result};
use sqlx::postgres::{PgConnection, PgPoolOptions};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

pub use sqlx;

pub async fn connect(url: &str, max_connections: u32) -> Result<PgPool> {
    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .connect(url)
        .await?;
    Ok(pool)
}

/// Apply pending migrations. Call with the owner pool (`SOTUN_OWNER_DATABASE_URL`).
pub async fn migrate(owner_pool: &PgPool) -> Result<()> {
    sqlx::migrate!("../../migrations")
        .run(owner_pool)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "migration failed");
            sotun_types::Error::internal().detail(format!("migration failed: {e}"))
        })
}

/// A transaction carrying the RLS scope. Drop without `commit` = rollback.
pub struct Tx {
    inner: Transaction<'static, Postgres>,
    pub user_id: Option<Uuid>,
    pub tenant_id: Option<Uuid>,
}

impl Tx {
    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.inner
    }
    pub async fn commit(self) -> Result<()> {
        self.inner.commit().await?;
        Ok(())
    }
    /// Switch the active tenant inside the same transaction (after a membership check).
    pub async fn scope_tenant(&mut self, tenant_id: Uuid) -> Result<()> {
        set(&mut self.inner, "sotun.tenant_id", &tenant_id.to_string()).await?;
        self.tenant_id = Some(tenant_id);
        Ok(())
    }
    /// Set any other transaction-local setting (e.g. `sotun.invite_hash`).
    pub async fn set_local(&mut self, key: &str, value: &str) -> Result<()> {
        set(&mut self.inner, key, value).await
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
    let mut inner = pool.begin().await?;
    sqlx::query(
        "select set_config('sotun.user_id', $1, true), set_config('sotun.tenant_id', $2, true)",
    )
    .bind(user_id.map(|u| u.to_string()).unwrap_or_default())
    .bind(tenant_id.map(|t| t.to_string()).unwrap_or_default())
    .execute(&mut *inner)
    .await?;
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
