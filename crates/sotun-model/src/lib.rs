//! # sotun-model  (M2 owns this crate; M1 ships the public shape)
//!
//! The definition language. An app lives in `apps/<app>/` and is plain files:
//!
//! ```text
//! apps/crm/
//!   app.yaml            # AppDef header: key, version, title, depends_on
//!   models/lead.yaml    # one ModelDef per file (file stem = model key)
//!   policies.yaml       # sotun-authz PolicySet
//!   views/*.yaml        # list/form/kanban views        (M5)
//!   workflows/*.yaml    # state machines                (M4)
//!   reports/*.yaml      # aggregations                  (M4)
//! ```
//!
//! Contract for other crates:
//! - [`load_app`] parses a folder into an [`AppDef`]; [`validate_app`] returns *all* problems as
//!   `Error::validation(Vec<FieldError>)` with paths like `apps/crm/models/lead.yaml/fields/amount/type`
//!   and a `hint` an agent can apply. Never stop at the first error.
//! - Keys (`app`, model, field) obey `sotun_types::is_valid_key`.
//! - Table name for a model = `<app>_<model>` in the tenant schema (see docs/architecture.md).
//! - `sotun-store` and `sotun-engine` consume these types; do not add DB or HTTP deps here.

use std::path::Path;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use sotun_types::{Error, FieldError, Result};

/// Localised text: either a plain string (English) or a map `{ en: "...", fa: "..." }`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum I18n {
    Plain(String),
    Map(IndexMap<String, String>),
}

impl I18n {
    pub fn get(&self, lang: &str) -> &str {
        match self {
            I18n::Plain(s) => s,
            I18n::Map(m) => m.get(lang).or_else(|| m.get("en")).or_else(|| m.values().next()).map(|s| s.as_str()).unwrap_or(""),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppDef {
    pub app: String,
    pub version: String,
    pub title: I18n,
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Filled by [`load_app`] from `models/*.yaml`; may also be inline.
    #[serde(default)]
    pub models: IndexMap<String, ModelDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelDef {
    pub title: I18n,
    #[serde(default)]
    pub title_plural: Option<I18n>,
    /// Field used as the record's display name (default: first `string` field).
    #[serde(default)]
    pub display: Option<String>,
    pub fields: IndexMap<String, FieldDef>,
    /// Unique constraints: lists of field keys.
    #[serde(default)]
    pub unique: Vec<Vec<String>>,
    /// Keep an audit trail of changes (default true).
    #[serde(default = "yes")]
    pub audit: bool,
    /// Soft delete via `archived_at` (default true).
    #[serde(default = "yes")]
    pub archive: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldDef {
    #[serde(rename = "type")]
    pub ty: FieldType,
    #[serde(default)]
    pub label: Option<I18n>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<serde_json::Value>,
    /// `enum`: allowed values.
    #[serde(default)]
    pub values: Vec<String>,
    /// `ref`: target `<model>` or `<app>.<model>`.
    #[serde(default)]
    pub to: Option<String>,
    /// `string`: max length; `decimal`/`money`: scale.
    #[serde(default)]
    pub max: Option<i64>,
    #[serde(default)]
    pub min: Option<i64>,
    #[serde(default)]
    pub scale: Option<u8>,
    #[serde(default)]
    pub help: Option<I18n>,
    /// Computed fields (read-only), expression language defined in M2.
    #[serde(default)]
    pub compute: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FieldType {
    String,
    Text,
    Int,
    Decimal,
    Money,
    Bool,
    Date,
    Datetime,
    Enum,
    Ref,
    Email,
    Phone,
    Url,
    Json,
    File,
}

impl FieldType {
    /// Postgres column type the store uses (M2 may refine).
    pub fn pg_type(self, scale: Option<u8>) -> String {
        match self {
            FieldType::String | FieldType::Email | FieldType::Phone | FieldType::Url | FieldType::Enum => "text".into(),
            FieldType::Text => "text".into(),
            FieldType::Int => "bigint".into(),
            FieldType::Decimal => format!("numeric(28,{})", scale.unwrap_or(6)),
            FieldType::Money => format!("numeric(20,{})", scale.unwrap_or(2)),
            FieldType::Bool => "boolean".into(),
            FieldType::Date => "date".into(),
            FieldType::Datetime => "timestamptz".into(),
            FieldType::Ref => "uuid".into(),
            FieldType::Json => "jsonb".into(),
            FieldType::File => "jsonb".into(),
        }
    }
}

/// Load `apps/<app>/app.yaml` + `models/*.yaml`. Parse errors become field errors with the file path.
pub fn load_app(dir: &Path) -> Result<AppDef> {
    let file = dir.join("app.yaml");
    let path = file.display().to_string();
    let src = std::fs::read_to_string(&file).map_err(|e| Error::not_found("definition.app_missing").detail(format!("{path}: {e}")))?;
    let mut app: AppDef = serde_yaml::from_str(&src).map_err(|e| parse_err(&path, e))?;
    let models_dir = dir.join("models");
    if let Ok(rd) = std::fs::read_dir(&models_dir) {
        let mut files: Vec<_> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "yaml" || x == "yml")).collect();
        files.sort();
        for f in files {
            let p = f.display().to_string();
            let key = f.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
            let src = std::fs::read_to_string(&f).map_err(|e| Error::internal().detail(format!("{p}: {e}")))?;
            let m: ModelDef = serde_yaml::from_str(&src).map_err(|e| parse_err(&p, e))?;
            app.models.insert(key, m);
        }
    }
    Ok(app)
}

fn parse_err(path: &str, e: serde_yaml::Error) -> Error {
    let loc = e.location().map(|l| format!(" (line {}, column {})", l.line(), l.column())).unwrap_or_default();
    Error::validation(vec![FieldError::new(path, "definition.parse", format!("{e}{loc}")).hint("fix the YAML; see docs/definition-reference.md")])
}

/// Structural validation. M1: keys + enum/ref basics. M2 extends (types, defaults, computes,
/// cross-app refs, policies vs models, migration safety).
pub fn validate_app(app: &AppDef, base: &str) -> Result<()> {
    let mut errs = vec![];
    if !sotun_types::is_valid_key(&app.app) {
        errs.push(FieldError::new(format!("{base}/app"), "definition.bad_key", format!("`{}` is not a valid key", app.app)).hint("snake_case, starts with a letter"));
    }
    for (mk, m) in &app.models {
        let mp = format!("{base}/models/{mk}");
        if !sotun_types::is_valid_key(mk) {
            errs.push(FieldError::new(&mp, "definition.bad_key", format!("model key `{mk}` is invalid")).hint("snake_case, e.g. `sales_order`"));
        }
        if m.fields.is_empty() {
            errs.push(FieldError::new(format!("{mp}/fields"), "definition.no_fields", "a model needs at least one field"));
        }
        for (fk, f) in &m.fields {
            let fp = format!("{mp}/fields/{fk}");
            if !sotun_types::is_valid_key(fk) || RESERVED.contains(&fk.as_str()) {
                errs.push(FieldError::new(&fp, "definition.bad_field_key", format!("field key `{fk}` is invalid or reserved")).hint(format!("reserved: {}", RESERVED.join(", "))));
            }
            if f.ty == FieldType::Enum && f.values.is_empty() {
                errs.push(FieldError::new(format!("{fp}/values"), "definition.enum_values", "enum needs `values`").hint("values: [new, won, lost]"));
            }
            if f.ty == FieldType::Ref && f.to.is_none() {
                errs.push(FieldError::new(format!("{fp}/to"), "definition.ref_target", "ref needs `to`").hint("to: contact  (or other_app.model)"));
            }
            if let Some(to) = &f.to
                && !to.contains('.')
                && !app.models.contains_key(to)
            {
                errs.push(FieldError::new(format!("{fp}/to"), "definition.unknown_model", format!("no model `{to}` in app `{}`", app.app)));
            }
        }
        if let Some(d) = &m.display
            && !m.fields.contains_key(d)
        {
            errs.push(FieldError::new(format!("{mp}/display"), "definition.unknown_field", format!("no field `{d}`")));
        }
    }
    if errs.is_empty() { Ok(()) } else { Err(Error::validation(errs)) }
}

/// Columns every model table has; field keys may not use them.
pub const RESERVED: &[&str] = &["id", "tenant_id", "created_at", "created_by", "updated_at", "updated_by", "archived_at", "version"];
