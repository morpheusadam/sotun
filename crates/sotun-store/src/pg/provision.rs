//! Tenant provisioning without the owner credential in the server process (SEC-1).
//!
//! A server built without an owner URL never runs DDL. For a workspace whose model schema is
//! complete and current (checked on the runtime pool) it just serves. Otherwise it files a row in
//! `sotun.provision_requests` (allowed by RLS only for workspaces the caller belongs to), sends
//! `pg_notify('sotun_provision', <tenant id>)` and waits a few seconds; the separate process
//! `sotun provisioner` (owner role) creates or updates the schema and deletes the row. When the
//! wait runs out the caller gets `503 store.provisioning` with `Retry-After`.

use std::future::Future;
use std::time::{Duration, Instant};

use sqlx::postgres::PgListener;
use sotun_types::{Error, Principal, Result};
use sqlx::{AssertSqlSafe, Row};
use uuid::Uuid;

use super::PgStore;
use crate::ddl;
use crate::names::{q, qt, schema_name};

/// The Postgres channel the server notifies and the provisioner listens on.
pub const PROVISION_CHANNEL: &str = "sotun_provision";
/// How long a request waits for the provisioner before answering 503.
const WAIT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(250);
/// The provisioner also scans the table on this interval (a missed notification costs at most this).
const SCAN_EVERY: Duration = Duration::from_secs(10);

fn provisioning() -> Error {
    let mut e = Error::new(503, "store.provisioning").detail(
        "this workspace's tables are being prepared; retry in a few seconds",
    );
    e.retry_after_secs = Some(2);
    e
}

impl PgStore {
    /// Check-only: the tenant schema exists and every app's latest recorded fingerprint equals the
    /// current catalog fingerprint. Runs on the runtime pool (it only reads).
    pub async fn is_provisioned(&self, tenant: Uuid) -> Result<bool> {
        let schema = schema_name(tenant);
        let row = sqlx::query(
            "select exists(select 1 from pg_namespace where nspname = $1) as s, \
             to_regclass($2) is not null as m",
        )
        .bind(&schema)
        .bind(format!("{}.sotun_migrations", q(&schema)))
        .fetch_one(&self.pool)
        .await?;
        if !(row.try_get::<bool, _>("s")? && row.try_get::<bool, _>("m")?) {
            return Ok(false);
        }
        let want = ddl::fingerprint(&ddl::specs(&self.catalog, &schema)?);
        let rows = sqlx::query(AssertSqlSafe(format!(
            "select distinct on (app) app, fingerprint from {} order by app, id desc",
            qt(&schema, "sotun_migrations")
        )))
        .fetch_all(&self.pool)
        .await?;
        let have: std::collections::HashMap<String, String> = rows
            .iter()
            .filter_map(|r| Some((r.try_get("app").ok()?, r.try_get("fingerprint").ok()?)))
            .collect();
        Ok(self
            .catalog
            .ordered()
            .iter()
            .all(|a| have.get(&a.app) == Some(&want)))
    }

    /// `ensure` for a store without an owner: check, else file a request and wait briefly.
    pub(super) async fn ensure_delegated(
        &self,
        p: &Principal,
        tenant: Uuid,
        schema: String,
    ) -> Result<(Uuid, String)> {
        self.require_workspace(p, tenant).await?;
        if self.is_provisioned(tenant).await? {
            self.mark_ready(tenant);
            return Ok((tenant, schema));
        }
        // Operators are not members, so RLS would refuse the request row; they run
        // `sotun migrate --tenant <id>` (or the provisioner) instead.
        if !p.operator {
            self.file_request(p, tenant).await?;
            let deadline = Instant::now() + WAIT;
            while Instant::now() < deadline {
                tokio::time::sleep(POLL).await;
                if self.is_provisioned(tenant).await? {
                    self.mark_ready(tenant);
                    return Ok((tenant, schema));
                }
            }
        }
        Err(provisioning())
    }

    pub(super) fn mark_ready(&self, tenant: Uuid) {
        self.ready
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(tenant);
    }

    /// One request row plus a notification, in a transaction scoped to the caller.
    async fn file_request(&self, p: &Principal, tenant: Uuid) -> Result<()> {
        let mut tx = sotun_db::begin(&self.pool, p).await?;
        sqlx::query(
            "insert into sotun.provision_requests (tenant_id) values ($1) on conflict do nothing",
        )
        .bind(tenant)
        .execute(tx.conn())
        .await?;
        sqlx::query("select pg_notify($1, $2)")
            .bind(PROVISION_CHANNEL)
            .bind(tenant.to_string())
            .execute(tx.conn())
            .await?;
        tx.commit().await
    }

    /// Workspaces with an open provisioning request (owner role).
    pub async fn pending_provision_requests(&self) -> Result<Vec<Uuid>> {
        let pool = self.owner().await?;
        let rows = sqlx::query(
            "select tenant_id from sotun.provision_requests order by requested_at, tenant_id limit 200",
        )
        .fetch_all(pool)
        .await?;
        Ok(rows
            .iter()
            .filter_map(|r| r.try_get::<Uuid, _>("tenant_id").ok())
            .collect())
    }

    /// Serve every open request once: create or update the schema (non-destructive), then delete
    /// the row. A failing tenant stays queued and is logged; the others still run. Returns the
    /// tenants that were provisioned.
    pub async fn run_provision_once(&self) -> Result<Vec<Uuid>> {
        let mut done = vec![];
        for tenant in self.pending_provision_requests().await? {
            match self.migrate_tenant(tenant, false).await {
                Ok(_) => {
                    let pool = self.owner().await?;
                    sqlx::query("delete from sotun.provision_requests where tenant_id = $1")
                        .bind(tenant)
                        .execute(pool)
                        .await?;
                    tracing::info!(%tenant, "tenant provisioned");
                    done.push(tenant);
                }
                Err(e) => tracing::error!(%tenant, error = %e, "tenant provisioning failed"),
            }
        }
        Ok(done)
    }

    /// The `sotun provisioner` loop: LISTEN on [`PROVISION_CHANNEL`], serve requests, and scan
    /// every 10 seconds as a fallback. Returns when `shutdown` resolves.
    pub async fn provisioner_loop(&self, shutdown: impl Future<Output = ()>) -> Result<()> {
        let pool = self.owner().await?;
        let mut listener = PgListener::connect_with(pool).await?;
        listener.listen(PROVISION_CHANNEL).await?;
        tracing::info!(channel = PROVISION_CHANNEL, "provisioner listening");
        tokio::pin!(shutdown);
        loop {
            if let Err(e) = self.run_provision_once().await {
                tracing::error!(error = %e, "provisioning pass failed");
            }
            tokio::select! {
                _ = &mut shutdown => return Ok(()),
                n = listener.recv() => {
                    if let Err(e) = n {
                        tracing::warn!(error = %e, "provisioner listener error; reconnecting");
                    }
                }
                _ = tokio::time::sleep(SCAN_EVERY) => {}
            }
        }
    }
}
