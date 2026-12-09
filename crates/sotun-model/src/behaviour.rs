//! Behaviour definitions (M4): workflows, reports, notification rules and scheduled jobs.
//! Plain data like `types.rs`; checks live in `validate.rs`.
//!
//! Files: `workflows/<model>.yaml`, `reports/<key>.yaml`, `notifications/<key>.yaml`,
//! `jobs/<key>.yaml` (the key is the file stem; they may also sit inline in `app.yaml`).

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::filter::Filter;
use crate::types::I18n;

// ---------------------------------------------------------------------------------- workflows

/// A state machine over one enum field of one model. Every transition becomes the capability
/// `<app>.<model>.<transition>`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowDef {
    pub model: String,
    /// The `enum` field that holds the state. Must be `readonly: true` and have a `default`.
    pub field: String,
    #[serde(default)]
    pub title: Option<I18n>,
    /// States no transition may leave.
    #[serde(default, rename = "final")]
    pub final_states: Vec<String>,
    pub transitions: IndexMap<String, TransitionDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransitionDef {
    #[serde(default)]
    pub title: Option<I18n>,
    /// State(s) the record must be in; `"*"` = any state.
    pub from: StateList,
    pub to: String,
    /// Extra condition on the record (filter language), checked before the move.
    #[serde(default)]
    pub guard: Option<Filter>,
    #[serde(default)]
    pub guard_message: Option<I18n>,
    /// Roles allowed to run it. Empty = anyone the policies let through. Tenant admins always may.
    #[serde(default)]
    pub roles: Vec<String>,
    /// Fields that must be set (on the record or in the input) after the move.
    #[serde(default)]
    pub require: Vec<String>,
    /// Fields the caller may set in the same call.
    #[serde(default)]
    pub accept: Vec<String>,
    /// Fields the transition sets: a literal, or `"=expr"` (expression language).
    #[serde(default)]
    pub set: IndexMap<String, Value>,
    /// Event name (default: the target state). Emitted as `<app>.<model>.<event>.v1`.
    #[serde(default)]
    pub event: Option<String>,
    /// Capability tier (default `post`).
    #[serde(default)]
    pub tier: Option<TransitionTier>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionTier {
    Draft,
    Post,
    Admin,
}

/// One state name or a list of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StateList {
    One(String),
    Many(Vec<String>),
}

impl StateList {
    pub fn states(&self) -> Vec<&str> {
        match self {
            StateList::One(s) => vec![s.as_str()],
            StateList::Many(v) => v.iter().map(|s| s.as_str()).collect(),
        }
    }
    /// True for `"*"`.
    pub fn is_any(&self) -> bool {
        self.states().contains(&"*")
    }
    pub fn contains(&self, state: &str) -> bool {
        self.is_any() || self.states().contains(&state)
    }
}

impl TransitionDef {
    /// Event name without the app/model prefix.
    pub fn event_name(&self) -> &str {
        self.event.as_deref().unwrap_or(self.to.as_str())
    }
}

// ------------------------------------------------------------------------------------ reports

/// An aggregation over one model, exposed as the query capability `<app>.report.<key>`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportDef {
    pub model: String,
    #[serde(default)]
    pub title: Option<I18n>,
    /// Fixed filter; callers may add their own on top.
    #[serde(default)]
    pub filter: Option<Filter>,
    #[serde(default)]
    pub group_by: Vec<GroupBy>,
    pub measures: IndexMap<String, MeasureDef>,
    /// Output column names, `-` prefix = descending. Default: the group columns, ascending.
    #[serde(default)]
    pub sort: Vec<String>,
    /// Maximum rows (default 1000, at most 10000).
    #[serde(default)]
    pub limit: Option<u32>,
    /// Add a totals row over the whole filtered set (not only the returned rows).
    #[serde(default)]
    pub totals: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GroupBy {
    Field(String),
    Bucket {
        field: String,
        bucket: Bucket,
        #[serde(default, rename = "as")]
        alias: Option<String>,
    },
}

impl GroupBy {
    pub fn field(&self) -> &str {
        match self {
            GroupBy::Field(f) => f,
            GroupBy::Bucket { field, .. } => field,
        }
    }
    pub fn bucket(&self) -> Option<Bucket> {
        match self {
            GroupBy::Field(_) => None,
            GroupBy::Bucket { bucket, .. } => Some(*bucket),
        }
    }
    /// Output column name.
    pub fn column(&self) -> String {
        match self {
            GroupBy::Field(f) => f.clone(),
            GroupBy::Bucket { field, alias, .. } => alias.clone().unwrap_or_else(|| field.clone()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bucket {
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

impl Bucket {
    pub fn as_str(self) -> &'static str {
        match self {
            Bucket::Day => "day",
            Bucket::Week => "week",
            Bucket::Month => "month",
            Bucket::Quarter => "quarter",
            Bucket::Year => "year",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeasureDef {
    pub op: MeasureOp,
    /// Not needed for `count`.
    #[serde(default)]
    pub field: Option<String>,
    #[serde(default)]
    pub title: Option<I18n>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeasureOp {
    Count,
    CountDistinct,
    Sum,
    Avg,
    Min,
    Max,
}

impl MeasureOp {
    pub fn as_str(self) -> &'static str {
        match self {
            MeasureOp::Count => "count",
            MeasureOp::CountDistinct => "count_distinct",
            MeasureOp::Sum => "sum",
            MeasureOp::Avg => "avg",
            MeasureOp::Min => "min",
            MeasureOp::Max => "max",
        }
    }
}

// ------------------------------------------------------------------------------ notifications

/// "When this event happens, tell these people": runs on the event bus.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationDef {
    pub model: String,
    /// Event kind: exact (`crm.deal.won.v1`) or a prefix ending in `*` (`crm.deal.*`).
    pub on: String,
    /// Only notify when the record matches (filter language; `$user` is not available).
    #[serde(default)]
    pub when: Option<Filter>,
    /// Recipients: a user field of the record (`owner`), `created_by`, `updated_by` or a user UUID.
    pub to: Vec<String>,
    /// `inbox` (default, the in-app notifications list) or the name of a registered channel.
    #[serde(default = "inbox")]
    pub channel: String,
    /// Text; `{field}` placeholders are filled from the record.
    pub title: I18n,
    #[serde(default)]
    pub body: Option<I18n>,
}

fn inbox() -> String {
    "inbox".to_string()
}

// ----------------------------------------------------------------------------------------- jobs

/// A capability run on a cron schedule, once per tenant, as the system.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobDef {
    /// Five-field cron, UTC (see `cron.rs`).
    pub schedule: String,
    /// Fixed UTC offset the schedule is read in, e.g. `+03:30` (no daylight saving). Default UTC.
    #[serde(default)]
    pub utc_offset: Option<String>,
    /// The capability to run, e.g. `crm.deal.expire_stale`.
    pub capability: String,
    #[serde(default = "empty_object")]
    pub input: Value,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub title: Option<I18n>,
}

fn empty_object() -> Value {
    Value::Object(Default::default())
}

fn yes() -> bool {
    true
}
