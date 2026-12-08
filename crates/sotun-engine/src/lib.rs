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
//!
//! Behaviour (M4), all generated from the definition files:
//!
//! | id                      | kind    | tier  | what                                                        |
//! |-------------------------|---------|-------|-------------------------------------------------------------|
//! | `a.m.<transition>`      | command | post  | one per `workflows/` transition, see [`workflow`]          |
//! | `a.report.<key>`        | query   | read  | one per `reports/` file, see [`report`]                     |
//! | `a.m.export`            | query   | read  | CSV or JSON, paged through `list`, see [`io`]               |
//! | `a.m.import`            | command | draft | CSV or JSON with per-row errors, see [`io`]                 |
//!
//! Computed fields (`compute:`) are evaluated on read (virtual) or on every write (`stored: true`),
//! see [`computed`]. Notification rules (`notifications/`) subscribe to the event bus, see
//! [`notify_rules`]. Scheduled jobs (`jobs/`) and notification delivery run in the background
//! started by [`spawn_background`].

mod access;
mod common;
mod computed;
mod crud;
mod hooks;
mod io;
mod notify_rules;
mod report;
mod scheduler;
mod schema;
mod sync;
mod workflow;

use std::sync::Arc;

use sotun_kernel::{
    CapabilityDescriptor, Manifest, Plugin, Registrar, Tier, event_handler, handler,
};
use sotun_model::{AppDef, TransitionTier};
use sotun_store::ModelRef;
use sotun_types::Result;

pub use access::access_for;
pub use hooks::PluginHost;
pub use scheduler::spawn_background;
pub use sync::register as register_sync;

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
        VERBS
            .iter()
            .filter(|v| **v != "restore" || archive)
            .map(|v| format!("{}.{model}.{v}", self.app.app))
            .collect()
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

    fn build(&self, r: &mut Registrar) -> Result<()> {
        let app = &self.app.app;
        for (key, model) in &self.app.models {
            let title = model.title.get("en").to_string();
            let plan = Arc::new(computed::Plan::new(model));
            let plural = model
                .title_plural
                .as_ref()
                .map(|t| t.get("en").to_string())
                .unwrap_or_else(|| format!("{title}s"));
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
                let desc = CapabilityDescriptor {
                    output_schema: if verb == "list" {
                        schema::list_output(model)
                    } else {
                        schema::record_schema(model)
                    },
                    ..desc
                };
                let mref = ModelRef::new(app.clone(), key.clone());
                let def = Arc::new(model.clone());
                let plan = plan.clone();
                r.capability(
                    desc,
                    handler(move |ctx, input| {
                        crud::run(ctx, mref.clone(), def.clone(), plan.clone(), verb, input)
                    }),
                );
            }

            // export and import
            let mref = ModelRef::new(app.clone(), key.clone());
            let def = Arc::new(model.clone());
            let id = format!("{app}.{key}.export");
            let desc = CapabilityDescriptor::query(&id, &format!("Export {plural}"), schema::export_input(model))
                .describe("Exports the records the caller may read as CSV text or JSON rows. Same filter and sort as `list`; at most 20000 rows.");
            let desc = CapabilityDescriptor {
                output_schema: schema::export_output(),
                ..desc
            };
            let (mref2, def2, plan2) = (mref.clone(), def.clone(), plan.clone());
            r.capability(
                desc,
                handler(move |ctx, input| {
                    io::export(ctx, mref2.clone(), def2.clone(), plan2.clone(), input)
                }),
            );
            let id = format!("{app}.{key}.import");
            let desc = CapabilityDescriptor::command(&id, &format!("Import {plural}"), Tier::Draft, schema::import_input(model))
                .describe("Creates or upserts records from CSV text or JSON rows. Every row is validated and written on its own; the result lists failed rows with their row number. `dry_run` checks without writing.");
            let desc = CapabilityDescriptor {
                output_schema: schema::import_output(),
                ..desc
            };
            let plan2 = plan.clone();
            r.capability(
                desc,
                handler(move |ctx, input| {
                    io::import(ctx, mref.clone(), def.clone(), plan2.clone(), input)
                }),
            );
        }

        // workflow transitions
        for wf in self.app.workflows.values() {
            let Some(model) = self.app.model(&wf.model) else {
                continue;
            };
            let plan = Arc::new(computed::Plan::new(model));
            let wf = Arc::new(wf.clone());
            let model = Arc::new(model.clone());
            for (name, t) in &wf.transitions {
                let id = format!("{app}.{}.{name}", wf.model);
                let title = t
                    .title
                    .as_ref()
                    .map(|t| t.get("en").to_string())
                    .unwrap_or_else(|| name.replace('_', " "));
                let tier = match t.tier {
                    Some(TransitionTier::Draft) => Tier::Draft,
                    Some(TransitionTier::Admin) => Tier::Admin,
                    Some(TransitionTier::Post) | None => Tier::Post,
                };
                let from = if t.from.is_any() {
                    "any state".to_string()
                } else {
                    t.from.states().join(" or ")
                };
                let desc = CapabilityDescriptor::command(&id, &title, tier, schema::transition_input(&model, t))
                    .describe(&format!("Moves a record from {from} to `{}` (workflow field `{}`). Input: id, optional version, optional fields ({}).", t.to, wf.field, if t.accept.is_empty() { "none".to_string() } else { t.accept.join(", ") }));
                let desc = CapabilityDescriptor {
                    output_schema: schema::record_schema(&model),
                    ..desc
                };
                let mref = ModelRef::new(app.clone(), wf.model.clone());
                let (model, plan, wf2, name2, t2) = (
                    model.clone(),
                    plan.clone(),
                    wf.clone(),
                    name.clone(),
                    Arc::new(t.clone()),
                );
                r.capability(
                    desc,
                    handler(move |ctx, input| {
                        workflow::run(
                            ctx,
                            mref.clone(),
                            model.clone(),
                            plan.clone(),
                            wf2.clone(),
                            name2.clone(),
                            t2.clone(),
                            input,
                        )
                    }),
                );
            }
        }

        // reports
        for (key, def) in &self.app.reports {
            let Some(model) = self.app.model(&def.model) else {
                continue;
            };
            let id = format!("{app}.report.{key}");
            let title = def
                .title
                .as_ref()
                .map(|t| t.get("en").to_string())
                .unwrap_or_else(|| key.replace('_', " "));
            let desc = CapabilityDescriptor::query(&id, &title, schema::report_input())
                .describe(&format!("Report over `{}`: grouped and summed on the server. Returns {{ rows, totals? }}.", def.model));
            let desc = CapabilityDescriptor {
                output_schema: schema::report_output(),
                ..desc
            };
            let (key2, mref, model, def) = (
                key.clone(),
                ModelRef::new(app.clone(), def.model.clone()),
                Arc::new(model.clone()),
                Arc::new(def.clone()),
            );
            r.capability(
                desc,
                handler(move |ctx, input| {
                    report::run(
                        ctx,
                        key2.clone(),
                        mref.clone(),
                        model.clone(),
                        def.clone(),
                        input,
                    )
                }),
            );
        }

        // notification rules
        for (key, nd) in &self.app.notifications {
            let Some(model) = self.app.model(&nd.model) else {
                continue;
            };
            let (prefix, _) = notify_rules::pattern(&nd.on);
            let (key2, mref, nd2, model, plan) = (
                key.clone(),
                ModelRef::new(app.clone(), nd.model.clone()),
                Arc::new(nd.clone()),
                Arc::new(model.clone()),
                Arc::new(computed::Plan::new(model)),
            );
            r.on_event(
                &format!("notify.{key}"),
                prefix,
                event_handler(move |ctx, ev| {
                    notify_rules::handle(
                        ctx,
                        key2.clone(),
                        mref.clone(),
                        nd2.clone(),
                        model.clone(),
                        plan.clone(),
                        ev,
                    )
                }),
            );
        }
        Ok(())
    }
}

/// Run `work` as one unit of work for this request: every store call and `sotun_db::begin*` in it
/// uses one transaction with one commit, and events are delivered after that commit. `Err` rolls
/// everything back. PostgreSQL only (D-UOW-1).
///
/// ```ignore
/// sotun_engine::unit(&ctx, async {
///     let invoice = store.create(&ctx.principal, &m, &fields, &access).await?;
///     store.create(&ctx.principal, &line, &line_fields, &access).await?;
///     Ok(invoice)
/// })
/// .await
/// ```
pub async fn unit<T>(
    ctx: &sotun_kernel::Ctx,
    work: impl std::future::Future<Output = sotun_types::Result<T>>,
) -> sotun_types::Result<T> {
    let pool = ctx.resource::<sqlx::PgPool>()?;
    ctx.resource::<sotun_store::StoreHandle>()?
        .prepare(&ctx.principal)
        .await?;
    ctx.kernel()
        .hold_events(sotun_db::unit(
            &pool,
            &ctx.principal,
            sotun_store::STATEMENT_TIMEOUT_MS,
            work,
        ))
        .await
}
