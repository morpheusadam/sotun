//! Plain data types of the definition language (what `apps/<app>/**/*.yaml` deserialises into).
//! No validation lives here: see `validate.rs`.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::behaviour::{JobDef, NotificationDef, ReportDef, WorkflowDef};
use crate::filter::Filter;
use crate::plugin::PluginDef;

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
            I18n::Map(m) => m
                .get(lang)
                .or_else(|| m.get("en"))
                .or_else(|| m.values().next())
                .map(|s| s.as_str())
                .unwrap_or(""),
        }
    }
}

/// One app = one folder under `SOTUN_APPS_DIR`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppDef {
    pub app: String,
    pub version: String,
    pub title: I18n,
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Filled by `load_app` from `models/*.yaml` (key = file stem); may also be inline.
    #[serde(default)]
    pub models: IndexMap<String, ModelDef>,
    /// Filled by `load_app` from `views/*.yaml` (key = file stem); may also be inline.
    #[serde(default)]
    pub views: IndexMap<String, ViewDef>,
    /// Filled from `workflows/*.yaml` (key = file stem = model key); may also be inline.
    #[serde(default)]
    pub workflows: IndexMap<String, WorkflowDef>,
    /// Filled from `reports/*.yaml` (key = file stem); may also be inline.
    #[serde(default)]
    pub reports: IndexMap<String, ReportDef>,
    /// Filled from `notifications/*.yaml` (key = file stem); may also be inline.
    #[serde(default)]
    pub notifications: IndexMap<String, NotificationDef>,
    /// Filled from `jobs/*.yaml` (key = file stem); may also be inline.
    #[serde(default)]
    pub jobs: IndexMap<String, JobDef>,
    /// Filled from `plugins/*.yaml` (key = file stem); may also be inline. WASM hooks (M8).
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub plugins: IndexMap<String, PluginDef>,
    /// Raw `policies.yaml` (parsed by `sotun-authz`; `sotun-model` only cross-checks it).
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub policies: Option<serde_json::Value>,
}

impl AppDef {
    /// `<app>_<model>`: the table name inside the tenant schema.
    pub fn table_name(&self, model: &str) -> String {
        format!("{}_{}", self.app, model)
    }
    pub fn model(&self, key: &str) -> Option<&ModelDef> {
        self.models.get(key)
    }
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
    /// Extra indexes.
    #[serde(default)]
    pub indexes: Vec<IndexDef>,
    /// Row check constraints (database `CHECK`), written in the filter language.
    #[serde(default)]
    pub constraints: Vec<CheckDef>,
    /// Default list order: field keys, `-field` = descending (default `-created_at`).
    #[serde(default)]
    pub sort: Vec<String>,
    /// Fields searched by the `q` list parameter (Postgres full-text, `simple` config, one GIN
    /// index per model). Text-like stored fields only: string, text, email, phone, url, enum.
    #[serde(default)]
    pub fulltext: Vec<String>,
    /// Keep an audit trail of changes (default true).
    #[serde(default = "yes")]
    pub audit: bool,
    /// Also keep the old and new value of every changed field on update rows (default false:
    /// field names only). Values may be personal data, so a model opts in. File and JSON fields
    /// are never copied.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub audit_values: bool,
    /// Soft delete via `archived_at` (default true).
    #[serde(default = "yes")]
    pub archive: bool,
    /// Record writes in the change log so local-first clients can pull and push this model
    /// (default false). Every write of a synced model takes the workspace sequence lock until it
    /// commits, so turn it on only for models a client keeps offline.
    #[serde(default)]
    pub sync: bool,
    /// Previous model key: the table is renamed instead of dropped and re-created.
    #[serde(default)]
    pub renamed_from: Option<String>,
    /// Marks this model as the line (child) side of a document: its records belong to one record
    /// of another model, which locks them and receives their roll-ups.
    #[serde(default)]
    pub parent: Option<ParentDef>,
}

/// Parent link of a child model, enforced by the store inside the write's own transaction.
///
/// On create, update, delete and restore of a child record the store locks the parent row
/// (`FOR UPDATE`), requires it to be live and to match `editable_when`, makes the `ref` field
/// immutable, copies the `inherit` fields from the parent, and recalculates the parent's
/// `rollup` fields. When the parent changes an inherited field, the children follow.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParentDef {
    /// The `ref` field of this model that points at the parent model.
    pub field: String,
    /// Condition the parent must meet for its children to be written (filter language, no `$user`).
    #[serde(default)]
    pub editable_when: Option<Filter>,
    /// Message when `editable_when` fails.
    #[serde(default)]
    pub locked_message: Option<I18n>,
    /// Child field -> parent field. The child value always equals the parent value: filled in
    /// when absent, rejected when different. Use plain scalar fields (date, enum, string, bool).
    #[serde(default)]
    pub inherit: IndexMap<String, String>,
}

/// A stored field the store keeps equal to an aggregate over the live child records.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollupDef {
    /// Child model key (same app).
    pub from: String,
    /// The `ref` field of the child that points at this model.
    pub via: String,
    /// Child field to add up (`int`, `decimal`, `money`). Absent: count the live child records.
    #[serde(default)]
    pub sum: Option<String>,
}

fn yes() -> bool {
    true
}

impl ModelDef {
    /// Declared display field, else the first `string` field, else `None` (records show their id).
    pub fn display_field(&self) -> Option<&str> {
        if let Some(d) = &self.display {
            return Some(d.as_str());
        }
        self.fields
            .iter()
            .find(|(_, f)| f.ty == FieldType::String)
            .map(|(k, _)| k.as_str())
    }
    /// Fields that have a column in the model table (not o2m, m2m or virtual computed).
    pub fn stored_fields(&self) -> impl Iterator<Item = (&String, &FieldDef)> {
        self.fields.iter().filter(|(_, f)| f.is_stored())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexDef {
    #[serde(default)]
    pub name: Option<String>,
    pub fields: Vec<String>,
    #[serde(default)]
    pub unique: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckDef {
    /// `snake_case` key, unique per model.
    pub name: String,
    /// Condition every row must satisfy (filter language; no `$user`).
    pub check: Filter,
    #[serde(default)]
    pub message: Option<I18n>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OnDelete {
    #[default]
    Restrict,
    SetNull,
    Cascade,
}

impl OnDelete {
    pub fn sql(self) -> &'static str {
        match self {
            OnDelete::Restrict => "restrict",
            OnDelete::SetNull => "set null",
            OnDelete::Cascade => "cascade",
        }
    }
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
    /// Relations: target `<model>`, `<app>.<model>` or `sotun.user`.
    #[serde(default)]
    pub to: Option<String>,
    /// `string`/`email`/`phone`/`url`: max length; numeric types: maximum value.
    #[serde(default)]
    pub max: Option<i64>,
    /// `int`/`decimal`/`money`: minimum value; `string`: minimum length.
    #[serde(default)]
    pub min: Option<i64>,
    /// `decimal`/`money`: digits after the point.
    #[serde(default)]
    pub scale: Option<u8>,
    #[serde(default)]
    pub help: Option<I18n>,
    /// Computed field: an expression over the other fields of the record (see `expr.rs`).
    /// Read-only. Evaluated when the record is read, unless `stored` is true.
    #[serde(default)]
    pub compute: Option<String>,
    /// Computed fields only: keep the value in a column, recalculated on every write. Stored
    /// computed fields can be filtered, sorted, indexed and used in reports.
    #[serde(default)]
    pub stored: bool,
    /// Single-column unique constraint.
    #[serde(default)]
    pub unique: bool,
    /// Single-column index.
    #[serde(default)]
    pub index: bool,
    /// many2one: what happens to this record when the target is hard-deleted.
    #[serde(default)]
    pub on_delete: Option<OnDelete>,
    /// one2many: the many2one field on the target model that points back here.
    #[serde(default)]
    pub inverse: Option<String>,
    /// Previous field key: the column is renamed instead of dropped and re-created.
    #[serde(default)]
    pub renamed_from: Option<String>,
    /// Not writable through the API (set by the system or by workflows).
    #[serde(default)]
    pub readonly: bool,
    /// Keep this field equal to an aggregate over child records (needs `readonly: true`).
    #[serde(default)]
    pub rollup: Option<RollupDef>,
    /// `ref` only: the target record must be live and match this condition (filter language,
    /// no `$user`). Checked on create and whenever the field is written.
    #[serde(default)]
    pub ref_where: Option<Filter>,
    /// Message when `ref_where` fails.
    #[serde(default)]
    pub ref_message: Option<I18n>,
}

impl FieldDef {
    /// True when the field has a column in the model table.
    pub fn is_stored(&self) -> bool {
        (self.compute.is_none() || self.stored)
            && !matches!(self.ty, FieldType::One2many | FieldType::Many2many)
    }
    /// A computed field that is evaluated on read and has no column.
    pub fn is_virtual_computed(&self) -> bool {
        self.compute.is_some() && !self.stored
    }
    pub fn on_delete(&self) -> OnDelete {
        self.on_delete.unwrap_or_default()
    }
    /// Scale of a `money`/`decimal` field with the type's default applied.
    pub fn effective_scale(&self) -> u8 {
        self.scale.unwrap_or(match self.ty {
            FieldType::Money => 2,
            _ => 6,
        })
    }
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
    /// many2one: a reference to one record (`many2one` is accepted as an alias).
    #[serde(alias = "many2one")]
    Ref,
    One2many,
    Many2many,
    Email,
    Phone,
    Url,
    Json,
    File,
}

impl FieldType {
    pub const ALL: &'static [&'static str] = &[
        "string",
        "text",
        "int",
        "decimal",
        "money",
        "bool",
        "date",
        "datetime",
        "enum",
        "ref",
        "many2one",
        "one2many",
        "many2many",
        "email",
        "phone",
        "url",
        "json",
        "file",
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            FieldType::String => "string",
            FieldType::Text => "text",
            FieldType::Int => "int",
            FieldType::Decimal => "decimal",
            FieldType::Money => "money",
            FieldType::Bool => "bool",
            FieldType::Date => "date",
            FieldType::Datetime => "datetime",
            FieldType::Enum => "enum",
            FieldType::Ref => "ref",
            FieldType::One2many => "one2many",
            FieldType::Many2many => "many2many",
            FieldType::Email => "email",
            FieldType::Phone => "phone",
            FieldType::Url => "url",
            FieldType::Json => "json",
            FieldType::File => "file",
        }
    }

    /// Postgres column type the store uses. Virtual relation types (`one2many`, `many2many`)
    /// have no column: the empty string.
    pub fn pg_type(self, scale: Option<u8>) -> String {
        match self {
            FieldType::String
            | FieldType::Email
            | FieldType::Phone
            | FieldType::Url
            | FieldType::Enum
            | FieldType::Text => "text".into(),
            FieldType::Int => "bigint".into(),
            FieldType::Decimal => format!("numeric(28,{})", scale.unwrap_or(6)),
            FieldType::Money => format!("numeric(20,{})", scale.unwrap_or(2)),
            FieldType::Bool => "boolean".into(),
            FieldType::Date => "date".into(),
            FieldType::Datetime => "timestamptz".into(),
            FieldType::Ref => "uuid".into(),
            FieldType::Json | FieldType::File => "jsonb".into(),
            FieldType::One2many | FieldType::Many2many => String::new(),
        }
    }

    /// Text-like types (stored as `text`).
    pub fn is_textual(self) -> bool {
        matches!(
            self,
            FieldType::String
                | FieldType::Text
                | FieldType::Email
                | FieldType::Phone
                | FieldType::Url
                | FieldType::Enum
        )
    }
    pub fn is_numeric(self) -> bool {
        matches!(self, FieldType::Int | FieldType::Decimal | FieldType::Money)
    }
    pub fn is_relation(self) -> bool {
        matches!(
            self,
            FieldType::Ref | FieldType::One2many | FieldType::Many2many
        )
    }
}

/// Where a relation points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefTarget {
    /// Model of the same app.
    Local(String),
    /// Model of another app (`app.model`).
    Other { app: String, model: String },
    /// The platform user table (`sotun.user`): stored as a plain uuid, no foreign key.
    User,
}

impl RefTarget {
    /// Parse a `to:` value relative to the app that declares it. `None` for malformed values.
    pub fn parse(to: &str, this_app: &str) -> Option<RefTarget> {
        if to == "sotun.user" {
            return Some(RefTarget::User);
        }
        match to.split_once('.') {
            None => sotun_types::is_valid_key(to).then(|| RefTarget::Local(to.to_string())),
            Some((a, m)) => {
                if !sotun_types::is_valid_key(a) || !sotun_types::is_valid_key(m) {
                    return None;
                }
                if a == this_app {
                    Some(RefTarget::Local(m.to_string()))
                } else {
                    Some(RefTarget::Other {
                        app: a.to_string(),
                        model: m.to_string(),
                    })
                }
            }
        }
    }
}

/// A saved UI view of one model (`views/<key>.yaml`, key = file stem).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewDef {
    pub model: String,
    #[serde(rename = "type")]
    pub kind: ViewKind,
    #[serde(default)]
    pub title: Option<I18n>,
    /// list: columns; kanban: card fields.
    #[serde(default)]
    pub columns: Vec<String>,
    /// Field keys, `-field` = descending.
    #[serde(default)]
    pub sort: Vec<String>,
    #[serde(default)]
    pub filter: Option<Filter>,
    /// kanban/list grouping field (enum or ref).
    #[serde(default)]
    pub group_by: Option<String>,
    /// form: sections of fields.
    #[serde(default)]
    pub sections: Vec<ViewSection>,
    /// Fields the search box looks in.
    #[serde(default)]
    pub search: Vec<String>,
    /// calendar: date or datetime field the events sit on.
    #[serde(default)]
    pub date: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewKind {
    List,
    Form,
    Kanban,
    Calendar,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewSection {
    #[serde(default)]
    pub title: Option<I18n>,
    pub fields: Vec<String>,
}

/// Columns every model table has; field keys may not use them.
pub const RESERVED: &[&str] = &[
    "id",
    "tenant_id",
    "created_at",
    "created_by",
    "updated_at",
    "updated_by",
    "archived_at",
    "version",
];

/// App keys an app may not use: the platform's own name and capability namespaces, and the static
/// segments of the tenant REST routes (`/api/v1/t/<slug>/<segment>`), which would hide the app's
/// generated routes (API-2). Keep in step with the server's route table.
pub const RESERVED_APP_KEYS: &[&str] = &[
    "sotun",
    "engine",
    "notify",
    "files",
    "cap",
    "members",
    "notifications",
    "invites",
    "events",
    "meta",
];

/// Verbs of the generated CRUD capabilities `<app>.<model>.<verb>`.
pub const STANDARD_VERBS: &[&str] = &["list", "get", "create", "update", "delete", "restore"];

/// Type of a reserved system column (used by filters and sorting).
pub fn system_column_type(name: &str) -> Option<FieldType> {
    match name {
        "id" | "tenant_id" | "created_by" | "updated_by" => Some(FieldType::Ref),
        "created_at" | "updated_at" | "archived_at" => Some(FieldType::Datetime),
        "version" => Some(FieldType::Int),
        _ => None,
    }
}
