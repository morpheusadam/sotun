//! The real [`Applier`]: what "put these definitions live" means for the dev server.
//!
//! Order matters, so that a failure never leaves a half-applied state:
//! 1. build the kernel from the new definitions (validates the engine-side wiring);
//! 2. migrate the dev workspace to the new tables (safe steps only; destructive ones are skipped
//!    and reported as warnings, `sotun migrate --allow-destructive` runs them on purpose);
//! 3. only then replace the background tasks and swap the router.
//!
//! Steps 1 and 2 can fail and leave the previous definitions serving. Step 3 cannot fail.

use std::path::PathBuf;
use std::sync::Arc;

use sotun_core::Config;
use sotun_server::{AppState, Limits, build_kernel_from, router_with_web};
use sotun_store::{PgStore, StepKind};
use sotun_types::Result;
use sqlx::PgPool;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::load::Loaded;
use crate::reload::Applier;
use crate::swap::Swap;

pub struct DevApplier {
    pub cfg: Config,
    pub pool: PgPool,
    pub tenant: Uuid,
    pub limits: Limits,
    /// Built web app (`web/dist`); served when it has an `index.html`.
    pub web: PathBuf,
    pub swap: Swap,
    background: Vec<JoinHandle<()>>,
}

impl DevApplier {
    pub fn new(
        cfg: Config,
        pool: PgPool,
        tenant: Uuid,
        limits: Limits,
        web: PathBuf,
        swap: Swap,
    ) -> Self {
        Self {
            cfg,
            pool,
            tenant,
            limits,
            web,
            swap,
            background: vec![],
        }
    }
}

impl Applier for DevApplier {
    async fn apply(&mut self, loaded: &Loaded) -> Result<Vec<String>> {
        let apps = loaded.apps.clone();
        let kernel =
            build_kernel_from(&self.cfg, &self.pool, apps.clone(), loaded.policies.clone())?;

        let store = PgStore::new(
            self.pool.clone(),
            Some(self.cfg.owner_database_url.clone()),
            apps.clone(),
        );
        let plan = store.migrate_tenant(self.tenant, false).await?;
        let warnings = plan
            .steps
            .iter()
            .filter(|s| s.kind == StepKind::Destructive)
            .map(|s| {
                format!(
                    "{}: skipped `{}` (data would be lost; run `sotun migrate --allow-destructive` to apply it)",
                    s.app, s.summary
                )
            })
            .collect();

        // Stop the old job worker and cron scheduler, start new ones for the new definitions.
        for h in self.background.drain(..) {
            h.abort();
        }
        self.background = sotun_engine::spawn_background(
            &kernel,
            &self.pool,
            apps,
            vec![Arc::new(sotun_notify::LogNotifier)],
            sotun_jobs::Worker::new(self.pool.clone()),
        );

        let mcp = sotun_mcp::McpServer::new(kernel.clone());
        let state = AppState {
            pool: self.pool.clone(),
            cfg: self.cfg.clone(),
            kernel,
            mcp,
        };
        self.swap
            .replace(router_with_web(state, self.limits, &self.web));
        Ok(warnings)
    }
}

impl Drop for DevApplier {
    fn drop(&mut self) {
        for h in self.background.drain(..) {
            h.abort();
        }
    }
}
