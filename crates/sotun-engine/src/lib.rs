//! # sotun-engine
//!
//! [`AppPlugin`] wraps one [`AppDef`] as a kernel [`Plugin`]. For every model `m` of app `a` it
//! registers the standard capabilities (owner = app key):
//!
//! | id               | kind    | tier  | what                                              |
//! |------------------|---------|-------|---------------------------------------------------|
//! | `a.m.list`       | query   | read  | filter, sort, cursor paging                       |
//! | `a.m.get`        | query   | read  | one record (archived ones too)                    |
//! | `a.m.create`     | command | draft | `{ fields }`                                      |
//! | `a.m.update`     | command | draft | `{ id, version, fields }`, optimistic concurrency |
//! | `a.m.delete`     | command | post  | `{ id, version }`, archives when `archive: true`  |
//! | `a.m.restore`    | command | post  | `{ id }`, only for models with `archive: true`    |
//!
//! Handlers resolve the [`sotun_store::StoreHandle`] resource and, when present, the
//! [`sotun_authz::PolicySet`] resource: the matching permits' `when` and `fields` become the row
//! scope and the field masks the store enforces. Events `a.m.created|updated|deleted|restored.v1`
//! are emitted after the write commits.

mod access;
mod crud;
mod schema;

use std::sync::Arc;

use sotun_kernel::{CapabilityDescriptor, Manifest, Plugin, Registrar, Tier, handler};
use sotun_model::AppDef;
use sotun_store::ModelRef;
use sotun_types::Result;

pub use access::access_for;

/// Standard CRUD verbs of a model.
pub const VERBS: [&str; 6] = ["list", "get", "create", "update", "delete", "restore"];

pub struct AppPlugin {
    pub app: AppDef,
}

impl AppPlugin {
    pub fn new(app: AppDef) -> Self {
        Self { app }
    }

    /// Standard capability ids for a model (used by docs, CLI and the MCP door).
    pub fn capability_ids(&self, model: &str) -> Vec<String> {
        let archive = self.app.model(model).is_some_and(|m| m.archive);
        VERBS.iter().filter(|v| **v != "restore" || archive).map(|v| format!("{}.{model}.{v}", self.app.app)).collect()
    }
}

impl Plugin for AppPlugin {
    fn manifest(&self) -> Manifest {
        Manifest { id: self.app.app.clone(), version: self.app.version.clone(), title: self.app.title.get("en").to_string(), depends_on: self.app.depends_on.clone() }
    }

    fn build(&self, r: &mut Registrar) -> Result<()> {
        let app = &self.app.app;
        for (key, model) in &self.app.models {
            let title = model.title.get("en").to_string();
            let plural = model.title_plural.as_ref().map(|t| t.get("en").to_string()).unwrap_or_else(|| format!("{title}s"));
            for verb in VERBS {
                if verb == "restore" && !model.archive {
                    continue;
                }
                let id = format!("{app}.{key}.{verb}");
                let desc = match verb {
                    "list" => CapabilityDescriptor::query(&id, &format!("List {plural}"), schema::list_input(model)).describe("Filtered, sorted, cursor-paged list. Returns { items, next_cursor }."),
                    "get" => CapabilityDescriptor::query(&id, &format!("Get {title}"), schema::get_input(model)).describe("One record by id, with many2many and one2many ids."),
                    "create" => CapabilityDescriptor::command(&id, &format!("Create {title}"), Tier::Draft, schema::create_input(model)).describe("Creates a record and returns it with its system fields."),
                    "update" => CapabilityDescriptor::command(&id, &format!("Update {title}"), Tier::Draft, schema::update_input(model))
                        .describe("Changes the given fields. `version` must be the version you read, else 412 record.version_conflict."),
                    "delete" => CapabilityDescriptor::command(&id, &format!("Delete {title}"), Tier::Post, schema::delete_input())
                        .describe(if model.archive { "Archives the record (restorable). Returns the record as it was." } else { "Deletes the record for good. Returns the record as it was." }),
                    _ => CapabilityDescriptor::command(&id, &format!("Restore {title}"), Tier::Post, schema::restore_input()).describe("Brings an archived record back.").idempotent(),
                };
                let desc = CapabilityDescriptor { output_schema: if verb == "list" { schema::list_output(model) } else { schema::record_schema(model) }, ..desc };
                let mref = ModelRef::new(app.clone(), key.clone());
                let def = Arc::new(model.clone());
                r.capability(desc, handler(move |ctx, input| crud::run(ctx, mref.clone(), def.clone(), verb, input)));
            }
        }
        Ok(())
    }
}

