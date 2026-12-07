//! # sotun-engine  (M2-M4 own this crate; M1 ships the entry points)
//!
//! [`AppPlugin`] wraps one [`AppDef`] as a kernel [`Plugin`]: for every model `m` of app `a` it
//! registers the standard capabilities (owner = app key):
//!
//! | id                 | kind    | tier  |
//! |--------------------|---------|-------|
//! | `a.m.list`         | query   | read  |
//! | `a.m.get`          | query   | read  |
//! | `a.m.create`       | command | draft |
//! | `a.m.update`       | command | draft |
//! | `a.m.delete`       | command | post  |
//! | `a.m.import`/`export` | command/query | draft/read (M4) |
//!
//! and emits events `a.m.created|updated|deleted` (v1). Handlers resolve the
//! `Arc<dyn RecordStore>` from kernel resources (`ctx.resource::<Arc<dyn RecordStore>>()`).
//! M1: the plugin registers nothing yet (manifest only), so the server boots with apps present.

use sotun_kernel::{Manifest, Plugin, Registrar};
use sotun_model::AppDef;
use sotun_types::Result;

pub struct AppPlugin {
    pub app: AppDef,
}

impl AppPlugin {
    pub fn new(app: AppDef) -> Self {
        Self { app }
    }
    /// Standard capability ids for a model (used by docs, CLI and the MCP door).
    pub fn capability_ids(&self, model: &str) -> Vec<String> {
        ["list", "get", "create", "update", "delete"].iter().map(|v| format!("{}.{model}.{v}", self.app.app)).collect()
    }
}

impl Plugin for AppPlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: self.app.app.clone(),
            version: self.app.version.clone(),
            title: self.app.title.get("en").to_string(),
            depends_on: self.app.depends_on.clone(),
        }
    }
    fn build(&self, _r: &mut Registrar) -> Result<()> {
        // M2: register CRUD capabilities per model here.
        Ok(())
    }
}
