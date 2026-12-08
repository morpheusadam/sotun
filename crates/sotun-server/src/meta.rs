//! `GET /api/v1/t/{slug}/meta`: the loaded app definitions in the shape the web UI kit reads
//! (`web/src/meta/types.ts`). Definitions are platform-wide, so the only check is that the caller
//! is a member of the workspace (the `TenantCtx` extractor).
//!
//! Mapping notes (see D-INT-02 in docs/DECISIONS.md):
//! - `one2many` / `many2many` fields are left out (the UI kit has no widget for them yet).
//! - A computed field is shown read-only.
//! - Calendar views are emitted as kind `calendar` with the `date` field; `reports` lists every
//!   report of the app (capability `<app>.report.<key>`) so the UI can run and show it.
//! - The first view of each kind of a model replaces the synthesized default (`<model>.list`,
//!   `<model>.form`, `<model>.kanban`); further views are keyed `<model>.<view key>`.
//! - `workflows` lists the transitions (capability id = `<app>.<model>.<transition>`), so the UI
//!   calls the transition instead of PATCHing the read-only state field.

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use serde_json::{Map, Value, json};
use sotun_core::{ApiResult, Json};
use sotun_mcp::AppCatalog;
use sotun_model::{
    AppDef, FieldDef, FieldType, ModelDef, ReportDef, ViewDef, ViewKind, WorkflowDef,
};
use sotun_tenancy::TenantCtx;

use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/v1/t/{slug}/meta", get(meta))
}

async fn meta(State(state): State<AppState>, _t: TenantCtx) -> ApiResult<Json<Value>> {
    let apps = state
        .kernel
        .resource::<AppCatalog>()
        .map(|c| c.0.clone())
        .unwrap_or_default();
    Ok(Json(build(&apps)))
}

fn to_json<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// The whole payload.
pub fn build(apps: &[AppDef]) -> Value {
    json!({ "apps": apps.iter().map(app_meta).collect::<Vec<_>>() })
}

fn app_meta(app: &AppDef) -> Value {
    let models: Map<String, Value> = app
        .models
        .iter()
        .map(|(k, m)| (k.clone(), model_meta(&app.app, k, m)))
        .collect();
    let mut o = Map::new();
    o.insert("app".into(), json!(app.app));
    o.insert("version".into(), json!(app.version));
    o.insert("title".into(), to_json(&app.title));
    o.insert("models".into(), Value::Object(models));
    o.insert("views".into(), Value::Object(views_meta(app)));
    let wf: Map<String, Value> = app
        .workflows
        .values()
        .map(|w| (w.model.clone(), workflow_meta(&app.app, w)))
        .collect();
    if !wf.is_empty() {
        o.insert("workflows".into(), Value::Object(wf));
    }
    let reports: Vec<Value> = app
        .reports
        .iter()
        .map(|(k, r)| report_meta(&app.app, k, r))
        .collect();
    if !reports.is_empty() {
        o.insert("reports".into(), Value::Array(reports));
    }
    Value::Object(o)
}

fn report_meta(app: &str, key: &str, r: &ReportDef) -> Value {
    let groups: Vec<Value> = r
        .group_by
        .iter()
        .map(|g| json!({ "column": g.column(), "field": g.field() }))
        .collect();
    let measures: Vec<Value> = r
        .measures
        .iter()
        .map(|(name, d)| {
            let mut m = json!({ "name": name, "op": to_json(&d.op), "field": d.field });
            if let Some(t) = &d.title {
                m["title"] = to_json(t);
            }
            m
        })
        .collect();
    json!({
        "key": key,
        "model": r.model,
        "title": to_json(&r.title),
        "capability": format!("{app}.report.{key}"),
        "groups": groups,
        "measures": measures,
        "totals": r.totals,
    })
}

fn model_meta(app: &str, key: &str, m: &ModelDef) -> Value {
    let fields: Map<String, Value> = m
        .fields
        .iter()
        .filter(|(_, f)| !matches!(f.ty, FieldType::One2many | FieldType::Many2many))
        .map(|(k, f)| (k.clone(), field_meta(app, f)))
        .collect();
    json!({
        "key": key, "app": app,
        "title": to_json(&m.title), "title_plural": to_json(&m.title_plural),
        "display": m.display, "archive": m.archive,
        "fields": Value::Object(fields),
    })
}

fn field_meta(app: &str, f: &FieldDef) -> Value {
    let mut o = Map::new();
    o.insert("type".into(), json!(f.ty.as_str()));
    let mut put = |k: &str, v: Value| {
        if !v.is_null() {
            o.insert(k.into(), v);
        }
    };
    put("label", to_json(&f.label));
    put("help", to_json(&f.help));
    if f.required {
        put("required", json!(true));
    }
    if f.readonly || f.compute.is_some() {
        put("readonly", json!(true));
    }
    put("max", json!(f.max));
    put("min", json!(f.min));
    put("scale", json!(f.scale));
    if !f.values.is_empty() {
        put("values", json!(f.values));
    }
    put("default", f.default.clone().unwrap_or(Value::Null));
    if let Some(to) = &f.to {
        let full = if to.contains('.') {
            to.clone()
        } else {
            format!("{app}.{to}")
        };
        put("to", json!(full));
    }
    Value::Object(o)
}

fn sort_specs(sort: &[String]) -> Value {
    json!(
        sort.iter()
            .map(|s| match s.strip_prefix('-') {
                Some(f) => json!({ "field": f, "dir": "desc" }),
                None => json!({ "field": s, "dir": "asc" }),
            })
            .collect::<Vec<_>>()
    )
}

fn views_meta(app: &AppDef) -> Map<String, Value> {
    let mut out = Map::new();
    for (vkey, v) in &app.views {
        let Some(model) = app.models.get(&v.model) else {
            continue;
        };
        let kind = match v.kind {
            ViewKind::List => "list",
            ViewKind::Form => "form",
            ViewKind::Kanban => "kanban",
            ViewKind::Calendar => "calendar",
        };
        let default_key = format!("{}.{kind}", v.model);
        // First of its kind replaces the synthesized default, later ones get their own key.
        let key = if out.contains_key(&default_key) {
            format!("{}.{vkey}", v.model)
        } else {
            default_key
        };
        let has_form = app
            .views
            .values()
            .any(|x| x.model == v.model && x.kind == ViewKind::Form);
        out.insert(key.clone(), view_meta(&key, kind, v, model, has_form));
    }
    out
}

fn view_meta(key: &str, kind: &str, v: &ViewDef, model: &ModelDef, has_form: bool) -> Value {
    let mut o = Map::new();
    o.insert("key".into(), json!(key));
    o.insert("model".into(), json!(v.model));
    o.insert("kind".into(), json!(kind));
    if let Some(t) = &v.title {
        o.insert("title".into(), to_json(t));
    }
    if has_form && kind != "form" {
        o.insert("open".into(), json!(format!("{}.form", v.model)));
    }
    match kind {
        "list" => {
            if !v.columns.is_empty() {
                o.insert("columns".into(), json!(v.columns));
            }
            if !v.sort.is_empty() {
                o.insert("sort".into(), sort_specs(&v.sort));
            }
            o.insert(
                "search".into(),
                if v.search.is_empty() {
                    json!(true)
                } else {
                    json!(v.search)
                },
            );
            let filters: Vec<&String> = model
                .fields
                .iter()
                .filter(|(_, f)| matches!(f.ty, FieldType::Enum | FieldType::Bool))
                .map(|(k, _)| k)
                .take(3)
                .collect();
            o.insert("filters".into(), json!(filters));
        }
        "form" => {
            if v.sections.is_empty() {
                let fields: Vec<&String> = model
                    .fields
                    .iter()
                    .filter(|(_, f)| !matches!(f.ty, FieldType::One2many | FieldType::Many2many))
                    .map(|(k, _)| k)
                    .collect();
                o.insert("fields".into(), json!(fields));
            } else {
                let sections: Vec<Value> = v
                    .sections
                    .iter()
                    .map(|s| json!({ "title": to_json(&s.title), "fields": s.fields }))
                    .collect();
                o.insert("sections".into(), json!(sections));
            }
        }
        "calendar" => {
            o.insert("date".into(), json!(v.date));
            let title = model.display.clone().or_else(|| {
                model
                    .fields
                    .iter()
                    .find(|(_, f)| f.ty == FieldType::String)
                    .map(|(k, _)| k.clone())
            });
            o.insert("title_field".into(), json!(title));
            if !v.columns.is_empty() {
                o.insert("columns".into(), json!(v.columns));
            }
        }
        _ => {
            let group = v.group_by.clone().unwrap_or_default();
            o.insert("group_by".into(), json!(group));
            let title = model.display.clone().or_else(|| {
                model
                    .fields
                    .iter()
                    .find(|(_, f)| f.ty == FieldType::String)
                    .map(|(k, _)| k.clone())
            });
            let fields: Vec<&String> = v.columns.iter().filter(|c| **c != group).collect();
            o.insert("card".into(), json!({ "title": title, "fields": fields }));
        }
    }
    Value::Object(o)
}

fn workflow_meta(app: &str, w: &WorkflowDef) -> Value {
    let transitions: Vec<Value> = w
        .transitions
        .iter()
        .map(|(name, t)| {
            json!({
                "name": name,
                "title": to_json(&t.title),
                "from": t.from.states(),
                "to": t.to,
                "capability": format!("{app}.{}.{name}", w.model),
                "accept": t.accept,
            })
        })
        .collect();
    json!({
        "field": w.field,
        "title": to_json(&w.title),
        "final": w.final_states,
        "transitions": transitions,
    })
}
