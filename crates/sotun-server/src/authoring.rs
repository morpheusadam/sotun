//! App authoring for AI agents: the capabilities that let an agent create and evolve an app over
//! MCP (or REST and the CLI, they are ordinary capabilities).
//!
//! | capability            | tier  | who                      | what                                              |
//! |-----------------------|-------|--------------------------|---------------------------------------------------|
//! | `sotun.app.list`      | read  | any signed-in member     | installed apps, and whether a restart is pending  |
//! | `sotun.app.describe`  | read  | any signed-in member     | one app definition (no policies)                  |
//! | `sotun.model.list`    | read  | any signed-in member     | models of one or all apps with their capabilities |
//! | `sotun.model.describe`| read  | any signed-in member     | one model: fields, workflow, views, capabilities  |
//! | `sotun.app.source`    | admin | workspace owner/admin    | the YAML files of an installed app, as written    |
//! | `sotun.app.draft`     | draft | workspace owner/admin    | validate YAML files, nothing is written           |
//! | `sotun.app.apply`     | admin | owner/admin (dry run); platform operator (real apply) | install or upgrade an app |
//!
//! There is no LLM in Sotun: the agent writes the YAML, these capabilities check it, show the
//! change and the DDL, and (for an operator) install it. Apps are instance-wide: the files go
//! to `SOTUN_APPS_DIR`, the calling workspace is migrated at once, other workspaces migrate on
//! first use, and the running server serves the new definitions after a restart
//! (`restart_required`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use sotun_authz::PolicySet;
use sotun_core::Config;
use sotun_kernel::{CapabilityDescriptor, Ctx, Registrar, Tier, handler};
use sotun_mcp::AppCatalog;
use sotun_model::{
    AppDef, load_app_files, load_plugin_modules, read_app_files, validate_app, validate_apps,
};
use sotun_store::{PgStore, Plan, StepKind};
use sotun_types::{Door, Error, FieldError, Result};
use sqlx::PgPool;
use uuid::Uuid;

/// Limits of one bundle: an app definition is a handful of small files.
const MAX_FILES: usize = 120;
const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_TOTAL_BYTES: usize = 1024 * 1024;

/// One real apply at a time per process (it swaps a folder and migrates).
static APPLY_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) fn register(r: &mut Registrar) {
    let files_schema = json!({
        "type": "object",
        "description": "The whole app definition as text: relative path -> YAML. Allowed paths: `app.yaml`, `policies.yaml` and `<models|views|workflows|reports|notifications|jobs>/<key>.yaml`.",
        "additionalProperties": { "type": "string" }
    });

    r.capability(
        CapabilityDescriptor::query(
            "sotun.app.list",
            "List the installed apps",
            json!({ "type": "object", "additionalProperties": false }),
        )
        .describe("Every app in the instance with its version, title and model keys. `restart_required` is true when the definition on disk is newer than the one the server is running (an apply happened, the server was not restarted yet)."),
        handler(|ctx: Ctx, _input: Value| async move { app_list(&ctx) }),
    );

    r.capability(
        CapabilityDescriptor::query(
            "sotun.app.describe",
            "Describe one installed app",
            json!({
                "type": "object",
                "properties": { "app": { "type": "string", "description": "App key, e.g. `crm`." } },
                "required": ["app"],
                "additionalProperties": false
            }),
        )
        .describe("The app definition as the engine understands it (models, views, workflows, reports, notifications, jobs; policies are left out, read them with `sotun.app.source`). Use it before changing an app."),
        handler(|ctx: Ctx, input: Value| async move { app_describe(&ctx, &input) }),
    );

    r.capability(
        CapabilityDescriptor::query(
            "sotun.model.list",
            "List models and their capabilities",
            json!({
                "type": "object",
                "properties": { "app": { "type": "string", "description": "Only this app." } },
                "additionalProperties": false
            }),
        )
        .describe("Every model with its field count and the capability ids you can call on it right now (`crm.lead.list`, ...). `callable` is false for a model that is installed on disk but not served yet (restart pending)."),
        handler(|ctx: Ctx, input: Value| async move { model_list(&ctx, &input) }),
    );

    r.capability(
        CapabilityDescriptor::query(
            "sotun.model.describe",
            "Describe one model",
            json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string" },
                    "model": { "type": "string" }
                },
                "required": ["app", "model"],
                "additionalProperties": false
            }),
        )
        .describe("The model definition (fields, types, constraints), its workflow, the views and reports on it, and the capabilities that act on it."),
        handler(|ctx: Ctx, input: Value| async move { model_describe(&ctx, &input) }),
    );

    let mut source = CapabilityDescriptor::query(
        "sotun.app.source",
        "Read the YAML files of an installed app",
        json!({
            "type": "object",
            "properties": { "app": { "type": "string" } },
            "required": ["app"],
            "additionalProperties": false
        }),
    )
    .describe("The app's files exactly as written on disk, including `policies.yaml`. Start from this when you evolve an app: change the files, then `sotun.app.draft` and `sotun.app.apply`.");
    source.tier = Tier::Admin;
    r.capability(
        source,
        handler(|ctx: Ctx, input: Value| async move { app_source(&ctx, &input).await }),
    );

    r.capability(
        CapabilityDescriptor::command(
            "sotun.app.draft",
            "Validate an app definition without applying it",
            Tier::Draft,
            json!({
                "type": "object",
                "properties": { "files": files_schema.clone() },
                "required": ["files"],
                "additionalProperties": false
            }),
        )
        .describe("Checks the files the way the server would load them. Nothing is written and nothing is changed. A bad definition answers 422 `validation.failed` with one entry per problem: `path` (file and key, e.g. `apps/crm/models/lead.yaml/fields/amount/type`), `code`, `message` and a `hint` with the fix. A good one returns the change against the installed version. Repeat until it is valid, then call `sotun.app.apply`.")
        .idempotent(),
        handler(|ctx: Ctx, input: Value| async move { app_draft(&ctx, &input) }),
    );

    let mut apply = CapabilityDescriptor::command(
        "sotun.app.apply",
        "Install or upgrade an app (dry run by default)",
        Tier::Admin,
        json!({
            "type": "object",
            "properties": {
                "files": files_schema,
                "dry_run": { "type": "boolean", "default": true, "description": "true (default): validate and show the database changes (DDL), write nothing. false: install; platform operators only." },
                "allow_destructive": { "type": "boolean", "default": false, "description": "Let the apply drop columns or tables. Without it a destructive plan is refused and nothing is written." }
            },
            "required": ["files"],
            "additionalProperties": false
        }),
    )
    .describe("Validates like `sotun.app.draft`, then plans the database changes for the calling workspace. With `dry_run: true` (the default) it returns the plan: each step is `safe`, `destructive` or `notice`, with its SQL. With `dry_run: false` (platform operators only) it writes the files to the apps folder (the previous version is kept under `.history/`), migrates this workspace, and reports `restart_required`: the server serves the new capabilities after a restart. Repeating the same files is a no-op. Always dry-run first and read `plan.destructive`.")
    .idempotent();
    apply.tier = Tier::Admin;
    r.capability(
        apply,
        handler(|ctx: Ctx, input: Value| async move { app_apply(&ctx, &input).await }),
    );
}

// ---------------------------------------------------------------- input helpers

fn required(path: &str, what: &str) -> Error {
    Error::validation(vec![FieldError::new(
        path,
        "validation.required",
        format!("{what} is required"),
    )])
}

fn text_arg(input: &Value, key: &str) -> Result<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| required(&format!("/{key}"), &format!("`{key}`")))
}

fn bool_arg(input: &Value, key: &str, default: bool) -> Result<bool> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(Error::validation(vec![FieldError::new(
            format!("/{key}"),
            "validation.wrong_type",
            format!("`{key}` must be true or false"),
        )])),
    }
}

fn key_ok(k: &str) -> bool {
    let mut c = k.chars();
    c.next().is_some_and(|f| f.is_ascii_lowercase())
        && k.len() <= 63
        && c.all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == '_')
}

/// `files`: an object of relative path -> YAML text, within the size limits.
fn bundle(input: &Value) -> Result<BTreeMap<String, String>> {
    let wrong = |path: &str, code: &str, msg: String, hint: &str| {
        Error::validation(vec![FieldError::new(path, code, msg).hint(hint)])
    };
    let Some(files) = input.get("files") else {
        return Err(wrong(
            "/files",
            "validation.required",
            "`files` is required".into(),
            "an object of relative path to YAML text, e.g. {\"app.yaml\": \"app: crm\\nversion: 0.1.0\\n...\"}",
        ));
    };
    let Some(map) = files.as_object() else {
        return Err(wrong(
            "/files",
            "validation.wrong_type",
            "`files` must be an object".into(),
            "relative path to YAML text",
        ));
    };
    let mut errs = vec![];
    let mut out = BTreeMap::new();
    let mut total = 0usize;
    if map.len() > MAX_FILES {
        errs.push(FieldError::new(
            "/files",
            "definition.too_many_files",
            format!("{} files; the limit is {MAX_FILES}", map.len()),
        ));
    }
    for (path, text) in map {
        let Some(text) = text.as_str() else {
            errs.push(
                FieldError::new(
                    format!("/files/{path}"),
                    "validation.wrong_type",
                    "a file must be YAML text (a string)",
                )
                .hint("put the whole file content in one string"),
            );
            continue;
        };
        if !path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'))
        {
            errs.push(
                FieldError::new(
                    format!("/files/{path}"),
                    "definition.bad_file_name",
                    "file names may use letters, digits, `_`, `-` and `.` only",
                )
                .hint("e.g. models/lead.yaml"),
            );
            continue;
        }
        if text.len() > MAX_FILE_BYTES {
            errs.push(FieldError::new(
                format!("/files/{path}"),
                "definition.file_too_large",
                format!("{} bytes; the limit is {MAX_FILE_BYTES}", text.len()),
            ));
            continue;
        }
        total += text.len();
        out.insert(path.clone(), text.to_string());
    }
    if !out.contains_key("app.yaml") && errs.is_empty() {
        errs.push(
            FieldError::new(
                "/files/app.yaml",
                "definition.app_missing",
                "`app.yaml` is missing from `files`",
            )
            .hint("every app has an app.yaml with `app:`, `version:` and `title:`"),
        );
    }
    if total > MAX_TOTAL_BYTES {
        errs.push(FieldError::new(
            "/files",
            "definition.bundle_too_large",
            format!("{total} bytes in all; the limit is {MAX_TOTAL_BYTES}"),
        ));
    }
    if errs.is_empty() {
        Ok(out)
    } else {
        Err(Error::validation(errs))
    }
}

/// The app key written in `app.yaml` (a plain scan, so that errors of the first parse already
/// carry the `apps/<key>/` prefix); `_` when it cannot be read.
fn guess_key(files: &BTreeMap<String, String>) -> String {
    files
        .get("app.yaml")
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix("app:"))
                .map(|v| v.split(" #").next().unwrap_or(v))
                .map(|v| v.trim().trim_matches(['"', '\'']).to_string())
        })
        .filter(|k| key_ok(k))
        .unwrap_or_else(|| "_".into())
}

// ---------------------------------------------------------------- catalog helpers

/// The apps a restart would serve: the folders on disk, or the running catalog when the disk
/// cannot be read as a whole.
fn installed(ctx: &Ctx) -> Result<Vec<AppDef>> {
    let cfg = ctx.resource::<Config>()?;
    match crate::load_apps(&cfg.apps_dir) {
        Ok((apps, _)) => Ok(apps),
        Err(_) => Ok(ctx.resource::<AppCatalog>()?.0.clone()),
    }
}

fn json_of(app: &AppDef) -> Value {
    serde_json::to_value(app).unwrap_or(Value::Null)
}

fn without_policies(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        o.remove("policies");
    }
    v
}

/// True when the running server serves a different definition of this app (or none).
fn restart_pending(ctx: &Ctx, app: &AppDef) -> bool {
    let running = ctx.resource::<AppCatalog>().ok();
    !running
        .and_then(|c| c.0.iter().find(|a| a.app == app.app).map(json_of))
        .is_some_and(|r| r == json_of(app))
}

fn not_found_app(key: &str, apps: &[AppDef]) -> Error {
    let known: Vec<&str> = apps.iter().map(|a| a.app.as_str()).collect();
    Error::not_found("app.not_found").detail(format!(
        "no app `{key}`; installed apps: {}",
        if known.is_empty() {
            "none".into()
        } else {
            known.join(", ")
        }
    ))
}

// ---------------------------------------------------------------- read capabilities

fn app_list(ctx: &Ctx) -> Result<Value> {
    let items: Vec<Value> = installed(ctx)?
        .iter()
        .map(|a| {
            json!({
                "app": a.app,
                "version": a.version,
                "title": a.title,
                "depends_on": a.depends_on,
                "models": a.models.keys().collect::<Vec<_>>(),
                "views": a.views.len(),
                "workflows": a.workflows.len(),
                "reports": a.reports.len(),
                "notifications": a.notifications.len(),
                "jobs": a.jobs.len(),
                "restart_required": restart_pending(ctx, a),
            })
        })
        .collect();
    Ok(json!({ "items": items }))
}

fn app_describe(ctx: &Ctx, input: &Value) -> Result<Value> {
    let key = text_arg(input, "app")?;
    let apps = installed(ctx)?;
    let app = apps
        .iter()
        .find(|a| a.app == key)
        .ok_or_else(|| not_found_app(&key, &apps))?;
    let mut v = without_policies(json_of(app));
    v["has_policies"] = json!(app.policies.is_some());
    v["restart_required"] = json!(restart_pending(ctx, app));
    Ok(v)
}

/// Capability ids of the running server that start with `prefix`.
fn capabilities_with(ctx: &Ctx, prefix: &str) -> Vec<Value> {
    ctx.kernel()
        .capabilities(Door::Mcp)
        .into_iter()
        .filter(|c| c.id.starts_with(prefix))
        .map(|c| json!({ "id": c.id, "title": c.title, "tier": c.tier, "kind": c.kind }))
        .collect()
}

fn model_list(ctx: &Ctx, input: &Value) -> Result<Value> {
    let only = input.get("app").and_then(Value::as_str);
    let apps = installed(ctx)?;
    if let Some(k) = only
        && !apps.iter().any(|a| a.app == k)
    {
        return Err(not_found_app(k, &apps));
    }
    let mut items = vec![];
    for a in apps.iter().filter(|a| only.is_none_or(|k| a.app == k)) {
        for (key, m) in &a.models {
            let caps = capabilities_with(ctx, &format!("{}.{key}.", a.app));
            items.push(json!({
                "app": a.app,
                "model": key,
                "title": m.title,
                "fields": m.fields.len(),
                "archive": m.archive,
                "callable": !caps.is_empty(),
                "capabilities": caps.iter().filter_map(|c| c.get("id").cloned()).collect::<Vec<_>>(),
            }));
        }
    }
    Ok(json!({ "items": items }))
}

fn model_describe(ctx: &Ctx, input: &Value) -> Result<Value> {
    let key = text_arg(input, "app")?;
    let model = text_arg(input, "model")?;
    let apps = installed(ctx)?;
    let app = apps
        .iter()
        .find(|a| a.app == key)
        .ok_or_else(|| not_found_app(&key, &apps))?;
    let Some(m) = app.models.get(&model) else {
        let known: Vec<&str> = app.models.keys().map(String::as_str).collect();
        return Err(Error::not_found("model.not_found").detail(format!(
            "app `{key}` has no model `{model}`; models: {}",
            known.join(", ")
        )));
    };
    let whole = json_of(app);
    let on_model = |group: &str| -> Value {
        let mut out = Map::new();
        if let Some(o) = whole.get(group).and_then(Value::as_object) {
            for (k, v) in o {
                if v.get("model").and_then(Value::as_str) == Some(model.as_str()) {
                    out.insert(k.clone(), v.clone());
                }
            }
        }
        Value::Object(out)
    };
    let caps = capabilities_with(ctx, &format!("{key}.{model}."));
    Ok(json!({
        "app": key,
        "model": model,
        "table": app.table_name(&model),
        "definition": m,
        "workflow": whole.get("workflows").and_then(|w| w.get(&model)).cloned().unwrap_or(Value::Null),
        "views": on_model("views"),
        "reports": on_model("reports"),
        "callable": !caps.is_empty(),
        "capabilities": caps,
        "restart_required": restart_pending(ctx, app),
    }))
}

async fn app_source(ctx: &Ctx, input: &Value) -> Result<Value> {
    let key = text_arg(input, "app")?;
    let apps = installed(ctx)?;
    if !key_ok(&key) || !apps.iter().any(|a| a.app == key) {
        return Err(not_found_app(&key, &apps));
    }
    let dir = ctx.resource::<Config>()?.apps_dir.join(&key);
    let files = blocking(move || read_app_files(&dir)).await??;
    Ok(json!({ "app": key, "files": files }))
}

// ---------------------------------------------------------------- draft

/// A bundle that loaded and validated, with the catalog a restart would serve after it.
struct Checked {
    app: AppDef,
    /// Installed version of the same app, when there is one.
    previous: Option<AppDef>,
    /// Every app after the change, in key order.
    catalog: Vec<AppDef>,
    /// Things that are valid but deserve a human look.
    warnings: Vec<Value>,
}

fn check(ctx: &Ctx, files: &BTreeMap<String, String>) -> Result<Checked> {
    let mut app = load_app_files(files, &format!("apps/{}", guess_key(files)))?;
    validate_app(&app, &format!("apps/{}", app.app))?;
    // A bundle is text, so it cannot carry the WASM module of a plugin. The module must already
    // be in the installed app's `plugins/` folder; `install` carries it over (D-M8-INT-1).
    if !app.plugins.is_empty() {
        let dir = ctx.resource::<Config>()?.apps_dir.join(&app.app);
        let base = format!("apps/{}", app.app);
        load_plugin_modules(&mut app, &dir, &base)?;
    }
    // `policies.yaml` is merged into the instance's policy set at start-up; a file that the
    // policy parser rejects would stop the server from booting after the apply.
    if let Some(src) = files.get("policies.yaml") {
        PolicySet::from_yaml(src, &format!("apps/{}/policies.yaml", app.app))?;
    }
    let installed = installed(ctx)?;
    let previous = installed.iter().find(|a| a.app == app.app).cloned();
    let mut catalog: Vec<AppDef> = installed.into_iter().filter(|a| a.app != app.app).collect();
    catalog.push(app.clone());
    catalog.sort_by(|a, b| a.app.cmp(&b.app));
    validate_apps(&catalog)?;
    let warnings = policy_warnings(&app);
    Ok(Checked {
        app,
        previous,
        catalog,
        warnings,
    })
}

/// The rules of an app's `policies.yaml` are merged into the instance-wide policy set, so a
/// pattern outside the app's own namespace (`*`, `sotun.*`, another app) widens access for the
/// whole instance. That can be intended, but a reviewer must see it.
fn policy_warnings(app: &AppDef) -> Vec<Value> {
    let Some(root) = app.policies.as_ref().and_then(Value::as_object) else {
        return vec![];
    };
    let own = format!("{}.", app.app);
    let mut out = vec![];
    for section in ["permit", "forbid"] {
        let Some(rules) = root.get(section).and_then(Value::as_array) else {
            continue;
        };
        for (i, rule) in rules.iter().enumerate() {
            let caps = rule.get("capabilities").and_then(Value::as_array);
            for (j, c) in caps.into_iter().flatten().enumerate() {
                let Some(p) = c.as_str() else { continue };
                if !p.starts_with(&own) {
                    out.push(json!({
                        "path": format!("apps/{}/policies.yaml/{section}/{i}/capabilities/{j}", app.app),
                        "code": "policy.outside_app",
                        "message": format!("`{p}` is not inside this app (`{}*`); policies are merged instance-wide, so this {section} rule reaches other apps", own),
                        "hint": "scope the pattern to this app's own capabilities unless the wider reach is intended",
                    }));
                }
            }
        }
    }
    out
}

fn names(v: &Value) -> BTreeSet<String> {
    v.as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default()
}

/// added / removed / changed keys of two JSON objects.
fn key_diff(old: &Value, new: &Value) -> (Vec<String>, Vec<String>, Vec<String>) {
    let (o, n) = (names(old), names(new));
    let added = n.difference(&o).cloned().collect();
    let removed = o.difference(&n).cloned().collect();
    let changed = o
        .intersection(&n)
        .filter(|k| old.get(k.as_str()) != new.get(k.as_str()))
        .cloned()
        .collect();
    (added, removed, changed)
}

/// What the new definition changes against the installed one (semantic: comments and
/// formatting do not count).
fn change(old: Option<&AppDef>, new: &AppDef) -> Value {
    let (o, n) = (old.map(json_of).unwrap_or(Value::Null), json_of(new));
    let mut out = Map::new();
    out.insert(
        "version".into(),
        json!({ "from": old.map(|a| a.version.clone()), "to": new.version }),
    );
    for group in [
        "models",
        "views",
        "workflows",
        "reports",
        "notifications",
        "jobs",
    ] {
        let (oo, nn) = (
            o.get(group).cloned().unwrap_or(Value::Null),
            n.get(group).cloned().unwrap_or(Value::Null),
        );
        let (added, removed, changed) = key_diff(&oo, &nn);
        if added.is_empty() && removed.is_empty() && changed.is_empty() {
            continue;
        }
        let mut g = Map::new();
        g.insert("added".into(), json!(added));
        g.insert("removed".into(), json!(removed));
        if group == "models" {
            let mut detail = Map::new();
            for k in &changed {
                let (a, r, c) = key_diff(
                    oo[k].get("fields").unwrap_or(&Value::Null),
                    nn[k].get("fields").unwrap_or(&Value::Null),
                );
                let strip = |v: &Value| {
                    let mut v = v.clone();
                    if let Some(m) = v.as_object_mut() {
                        m.remove("fields");
                    }
                    v
                };
                detail.insert(
                    k.clone(),
                    json!({
                        "fields_added": a,
                        "fields_removed": r,
                        "fields_changed": c,
                        "other_changes": strip(&oo[k]) != strip(&nn[k]),
                    }),
                );
            }
            g.insert("changed".into(), Value::Object(detail));
        } else {
            g.insert("changed".into(), json!(changed));
        }
        out.insert(group.into(), Value::Object(g));
    }
    let policies_changed = o.get("policies") != n.get("policies");
    if policies_changed {
        out.insert("policies".into(), json!("changed"));
    }
    out.insert("new_app".into(), json!(old.is_none()));
    Value::Object(out)
}

fn app_draft(ctx: &Ctx, input: &Value) -> Result<Value> {
    let files = bundle(input)?;
    let c = check(ctx, &files)?;
    let a = &c.app;
    Ok(json!({
        "ok": true,
        "app": a.app,
        "version": a.version,
        "title": a.title,
        "installed_version": c.previous.as_ref().map(|p| p.version.clone()),
        "counts": {
            "models": a.models.len(), "views": a.views.len(), "workflows": a.workflows.len(),
            "reports": a.reports.len(), "notifications": a.notifications.len(), "jobs": a.jobs.len(),
        },
        "change": change(c.previous.as_ref(), a),
        "warnings": c.warnings,
        "next": "Call sotun.app.apply with the same files (dry_run is on by default) to see the database changes.",
    }))
}

// ---------------------------------------------------------------- apply

/// Destructive steps of apps other than `app`.
fn destructive_elsewhere<'a>(plan: &'a Plan, app: &str) -> Vec<&'a sotun_store::Step> {
    plan.steps
        .iter()
        .filter(|s| s.app != app && s.kind == StepKind::Destructive)
        .collect()
}

fn plan_json(plan: &Plan, app: &str) -> Value {
    let destructive = plan
        .steps
        .iter()
        .any(|s| s.app == app && s.kind == StepKind::Destructive);
    json!({
        "schema": plan.schema,
        "up_to_date": plan.is_empty(),
        "destructive": destructive,
        "destructive_other_apps": !destructive_elsewhere(plan, app).is_empty(),
        "steps": plan.steps,
        "sql": plan.render(),
    })
}

async fn blocking<T, F>(f: F) -> Result<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::internal().detail(format!("background task failed: {e}")))
}

/// The folder swap of one apply: the new files are staged, the old folder moves to
/// `.history/<app>/<id>/` (nothing is deleted), the staged folder takes its place.
struct Swap {
    dir: PathBuf,
    history: Option<PathBuf>,
    id: String,
}

fn io_err(what: &str, e: std::io::Error) -> Error {
    Error::internal().detail(format!("{what}: {e}"))
}

fn install(apps_dir: &Path, key: &str, files: &BTreeMap<String, String>) -> Result<Swap> {
    let id = Uuid::now_v7().to_string();
    let staging = apps_dir.join(".staging").join(format!("{key}-{id}"));
    let staged = (|| -> Result<()> {
        for (path, text) in files {
            let p = staging.join(path);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).map_err(|e| io_err("create folder", e))?;
            }
            std::fs::write(&p, text).map_err(|e| io_err("write file", e))?;
        }
        Ok(())
    })();
    let dir = apps_dir.join(key);
    let staged =
        staged.and_then(|()| carry_modules(&dir.join("plugins"), &staging.join("plugins")));
    if let Err(e) = staged {
        // only our own half-written scratch folder; no installed version is touched
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    let mut history = None;
    if dir.exists() {
        let h = apps_dir.join(".history").join(key).join(&id);
        if let Some(parent) = h.parent() {
            std::fs::create_dir_all(parent).map_err(|e| io_err("create history folder", e))?;
        }
        std::fs::rename(&dir, &h).map_err(|e| io_err("keep the previous version", e))?;
        history = Some(h);
    }
    if let Err(e) = std::fs::rename(&staging, &dir) {
        if let Some(h) = &history {
            let _ = std::fs::rename(h, &dir);
        }
        return Err(io_err("install the new version", e));
    }
    Ok(Swap { dir, history, id })
}

/// Copy the plugin modules (`.wasm`, `.wat`, in any sub-folder) of the installed version into
/// the staged one: a bundle is text and cannot carry them. A symlink is copied as the file it
/// points to only when that file is inside the installed `plugins/` folder (the loader's rule),
/// so a link can never pull an outside file into the app.
fn carry_modules(from: &Path, to: &Path) -> Result<()> {
    let Ok(root) = from.canonicalize() else {
        return Ok(()); // no installed version, or no plugins/ folder
    };
    let mut stack = vec![root.clone()];
    while let Some(d) = stack.pop() {
        let rd = std::fs::read_dir(&d).map_err(|e| io_err("read plugins folder", e))?;
        for entry in rd {
            let entry = entry.map_err(|e| io_err("read plugins folder", e))?;
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| io_err("read module", e))?;
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            let is_module = path.extension().is_some_and(|x| x == "wasm" || x == "wat");
            if !is_module {
                continue;
            }
            let Ok(real) = path.canonicalize() else {
                continue; // a dangling link: the loader reports the missing module
            };
            if !real.starts_with(&root) || !real.is_file() {
                continue;
            }
            let Ok(rel) = path.strip_prefix(&root) else {
                continue;
            };
            let dst = to.join(rel);
            if dst.exists() {
                continue;
            }
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).map_err(|e| io_err("create folder", e))?;
            }
            std::fs::copy(&real, &dst).map_err(|e| io_err("copy plugin module", e))?;
        }
    }
    Ok(())
}

/// Put the previous folder back; the failed new one is kept beside it in `.history`.
fn undo(apps_dir: &Path, key: &str, swap: &Swap) {
    let failed = apps_dir
        .join(".history")
        .join(key)
        .join(format!("{}-failed", swap.id));
    if let Some(parent) = failed.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::rename(&swap.dir, &failed).is_err() {
        tracing::error!(app = key, "could not move the failed app version aside");
        return;
    }
    if let Some(h) = &swap.history
        && std::fs::rename(h, &swap.dir).is_err()
    {
        tracing::error!(app = key, "could not restore the previous app version");
    }
}

async fn app_apply(ctx: &Ctx, input: &Value) -> Result<Value> {
    let dry_run = bool_arg(input, "dry_run", true)?;
    let allow_destructive = bool_arg(input, "allow_destructive", false)?;
    if !dry_run && !ctx.principal.operator {
        return Err(Error::forbidden("app.apply_requires_operator").detail(
            "installing an app changes the whole instance (every workspace), so only a platform operator may do it; a dry run is open to workspace admins. Grant the flag with `sotun operator grant <email>`.",
        ));
    }
    let tenant = ctx
        .principal
        .tenant_id
        .ok_or_else(|| Error::bad_request("tenant.required"))?;
    let files = bundle(input)?;
    // Held from the check to the end: the installed versions `check` compares against must not
    // change under a second real apply.
    let _guard = if dry_run {
        None
    } else {
        Some(APPLY_LOCK.lock().await)
    };
    let c = check(ctx, &files)?;
    let key = c.app.app.clone();
    let cfg = ctx.resource::<Config>()?;
    let pool = ctx.resource::<PgPool>()?;

    let store = PgStore::new(
        (*pool).clone(),
        Some(cfg.owner_database_url.clone()),
        c.catalog.clone(),
    );
    let plan = store.plan_tenant(tenant).await?;
    let destructive = plan
        .steps
        .iter()
        .any(|s| s.app == key && s.kind == StepKind::Destructive);
    let elsewhere = destructive_elsewhere(&plan, &key);

    let mut out = json!({
        "ok": true,
        "dry_run": dry_run,
        "applied": false,
        "app": key,
        "version": c.app.version,
        "previous_version": c.previous.as_ref().map(|p| p.version.clone()),
        "change": change(c.previous.as_ref(), &c.app),
        "warnings": c.warnings,
        "plan": plan_json(&plan, &key),
    });
    if dry_run {
        out["next"] = json!(if destructive {
            "The plan drops data. Check `plan.steps`; an operator applies it with dry_run=false and allow_destructive=true."
        } else {
            "Looks safe. An operator applies it with dry_run=false."
        });
        return Ok(out);
    }
    if destructive && !allow_destructive {
        return Err(Error::conflict("app.destructive_change")
            .detail("the plan drops columns or tables; nothing was written. Review `sotun.app.apply` with dry_run=true, then repeat with allow_destructive=true if it is intended.")
            .with_errors(
                plan.steps
                    .iter()
                    .filter(|s| s.app == key && s.kind == StepKind::Destructive)
                    .map(|s| FieldError::new(format!("/plan/{}", s.app), "app.destructive_step", s.summary.clone()))
                    .collect(),
            ));
    }

    // `allow_destructive` is the operator's yes for THIS app. The migration runs the whole
    // catalog, so a destructive step of another app (its folder removed or changed on disk)
    // would ride along: refuse that instead.
    if allow_destructive && !elsewhere.is_empty() {
        return Err(Error::conflict("app.destructive_other_app")
            .detail("the plan also drops data of other apps; `allow_destructive` covers only the app being applied, so nothing was written. Fix those apps first, or apply them on their own.")
            .with_errors(
                elsewhere
                    .iter()
                    .map(|s| FieldError::new(format!("/plan/{}", s.app), "app.destructive_step", s.summary.clone()))
                    .collect(),
            ));
    }

    let existing_dir = cfg.apps_dir.join(&key);
    let (apps_dir, files2, key2) = (cfg.apps_dir.clone(), files.clone(), key.clone());
    let unchanged = {
        let dir = existing_dir.clone();
        blocking(move || read_app_files(&dir).ok())
            .await?
            .is_some_and(|f| f == files)
    };
    let swap = if unchanged {
        None
    } else {
        Some(blocking(move || install(&apps_dir, &key2, &files2)).await??)
    };

    let migrated = match PgStore::new(
        (*pool).clone(),
        Some(cfg.owner_database_url.clone()),
        c.catalog.clone(),
    )
    .migrate_tenant(tenant, allow_destructive)
    .await
    {
        Ok(p) => p,
        Err(e) => {
            if let Some(s) = swap {
                let (apps_dir, key) = (cfg.apps_dir.clone(), key.clone());
                let _ = blocking(move || undo(&apps_dir, &key, &s)).await;
            }
            return Err(e);
        }
    };

    let audit = async {
        let mut tx = sotun_db::begin(&pool, &ctx.principal).await?;
        sotun_db::audit(
            &mut tx,
            ctx.door,
            "sotun.app.apply",
            Some(&format!("sotun.app:{key}")),
            json!({
                "version": c.app.version,
                "previous_version": c.previous.as_ref().map(|p| p.version.clone()),
                "files_changed": !unchanged,
                "allow_destructive": allow_destructive,
                "steps": migrated.steps.len(),
            }),
            Some(&ctx.request_id),
        )
        .await?;
        tx.commit().await
    }
    .await;
    if let Err(e) = audit {
        tracing::error!(app = %key, error = %e, "app applied but the audit row failed");
        out["audit_warning"] =
            json!("the change was applied but its audit row could not be written");
    }

    let pending = restart_pending(ctx, &c.app);
    out["applied"] = json!(true);
    out["files_changed"] = json!(!unchanged);
    out["plan"] = plan_json(&migrated, &key);
    out["restart_required"] = json!(pending);
    out["next"] = json!(if pending {
        "Applied. Restart the server (`sotun serve`) so REST, MCP and the web app serve the new definitions; other workspaces migrate on first use."
    } else {
        "Nothing to change: the server already serves this definition."
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!("sotun-authoring-unit-{}", Uuid::now_v7()));
            std::fs::create_dir_all(&p).unwrap();
            Scratch(p)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn files(version: &str) -> BTreeMap<String, String> {
        BTreeMap::from([
            (
                "app.yaml".to_string(),
                format!("app: x\nversion: {version}\n"),
            ),
            ("models/m.yaml".to_string(), "title: m\n".to_string()),
        ])
    }

    #[test]
    fn install_writes_nested_files_and_keeps_the_previous_version() {
        let s = Scratch::new();
        let first = install(&s.0, "x", &files("0.1.0")).unwrap();
        assert!(first.history.is_none());
        assert_eq!(
            std::fs::read_to_string(s.0.join("x/models/m.yaml")).unwrap(),
            "title: m\n"
        );
        let second = install(&s.0, "x", &files("0.2.0")).unwrap();
        let kept = second.history.clone().expect("the old folder is kept");
        assert!(
            std::fs::read_to_string(kept.join("app.yaml"))
                .unwrap()
                .contains("0.1.0")
        );
        assert!(
            std::fs::read_to_string(s.0.join("x/app.yaml"))
                .unwrap()
                .contains("0.2.0")
        );
        assert!(
            !s.0.join(".staging")
                .join(format!("x-{}", second.id))
                .exists()
        );
    }

    #[test]
    fn install_carries_plugin_modules_over_but_never_an_outside_file() {
        let s = Scratch::new();
        let mut with_plugin = files("0.1.0");
        with_plugin.insert(
            "plugins/guard.yaml".to_string(),
            "module: guard.wasm\n".to_string(),
        );
        install(&s.0, "x", &with_plugin).unwrap();
        let plugins = s.0.join("x/plugins");
        std::fs::write(plugins.join("guard.wasm"), b"\0asm").unwrap();
        std::fs::create_dir_all(plugins.join("lib")).unwrap();
        std::fs::write(plugins.join("lib/inner.wat"), "(module)").unwrap();
        std::fs::write(plugins.join("notes.txt"), "not a module").unwrap();
        let outside = s.0.join("secret.wasm");
        std::fs::write(&outside, b"outside").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, plugins.join("escape.wasm")).unwrap();

        install(&s.0, "x", &with_plugin).unwrap();
        let plugins = s.0.join("x/plugins");
        assert_eq!(std::fs::read(plugins.join("guard.wasm")).unwrap(), b"\0asm");
        assert_eq!(
            std::fs::read_to_string(plugins.join("lib/inner.wat")).unwrap(),
            "(module)"
        );
        assert!(
            !plugins.join("notes.txt").exists(),
            "only modules are carried"
        );
        assert!(
            !plugins.join("escape.wasm").exists(),
            "a link out of plugins/ is not followed"
        );
        assert_eq!(
            std::fs::read_to_string(plugins.join("guard.yaml")).unwrap(),
            "module: guard.wasm\n"
        );
    }

    #[test]
    fn undo_puts_the_previous_version_back_and_keeps_the_failed_one() {
        let s = Scratch::new();
        install(&s.0, "x", &files("0.1.0")).unwrap();
        let swap = install(&s.0, "x", &files("0.2.0")).unwrap();
        undo(&s.0, "x", &swap);
        assert!(
            std::fs::read_to_string(s.0.join("x/app.yaml"))
                .unwrap()
                .contains("0.1.0")
        );
        let failed = s.0.join(".history/x").join(format!("{}-failed", swap.id));
        assert!(
            std::fs::read_to_string(failed.join("app.yaml"))
                .unwrap()
                .contains("0.2.0")
        );
    }

    #[test]
    fn a_failed_stage_leaves_no_scratch_folder_and_no_installed_change() {
        let s = Scratch::new();
        install(&s.0, "x", &files("0.1.0")).unwrap();
        // a file that cannot be written: its parent is a regular file
        let mut bad = files("0.2.0");
        bad.insert("app.yaml/inner.yaml".to_string(), "x".to_string());
        assert!(install(&s.0, "x", &bad).is_err());
        assert!(
            std::fs::read_to_string(s.0.join("x/app.yaml"))
                .unwrap()
                .contains("0.1.0")
        );
        let left: Vec<_> = std::fs::read_dir(s.0.join(".staging")).unwrap().collect();
        assert!(left.is_empty(), "scratch folder removed: {left:?}");
        assert!(!s.0.join(".history").exists());
    }

    #[test]
    fn policy_patterns_outside_the_app_are_flagged() {
        let mut app: AppDef = serde_json::from_value(
            json!({ "app": "crm", "version": "0.1.0", "title": { "en": "C" } }),
        )
        .unwrap();
        app.policies = Some(json!({
            "permit": [{ "roles": ["member"], "capabilities": ["crm.*.list", "*", "sotun.tenant.*"] }],
            "forbid": [{ "roles": ["x"], "capabilities": ["shop.order.delete"] }],
        }));
        let w = policy_warnings(&app);
        let paths: Vec<&str> = w.iter().map(|x| x["path"].as_str().unwrap()).collect();
        assert_eq!(
            paths,
            [
                "apps/crm/policies.yaml/permit/0/capabilities/1",
                "apps/crm/policies.yaml/permit/0/capabilities/2",
                "apps/crm/policies.yaml/forbid/0/capabilities/0",
            ]
        );
    }
}
