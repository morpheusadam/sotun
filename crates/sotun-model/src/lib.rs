//! Sotun model engine, definition side: typed app/model/field/view definitions, the YAML loader,
//! the filter language and the validator. No database code lives here; `sotun-store` turns these
//! definitions into tables and queries.
//!
//! Every error carries a stable code and an exact path such as
//! `apps/crm/models/lead.yaml/fields/amount/type`, so an agent or a person can fix it without
//! guessing. One run reports every problem, not only the first.

pub mod behaviour;
pub mod cron;
pub mod expr;
pub mod filter;
pub mod loader;
pub mod plugin;
pub mod types;
pub mod util;
pub mod validate;
pub mod validate_behaviour;
pub mod validate_plugins;

pub use behaviour::{
    Bucket, GroupBy, JobDef, MeasureDef, MeasureOp, NotificationDef, ReportDef, StateList,
    TransitionDef, TransitionTier, WorkflowDef,
};
pub use cron::Cron;
pub use expr::Expr;
pub use filter::{Filter, Op};
pub use loader::{load_app, load_app_files, load_plugin_modules, norm, read_app_files};
pub use plugin::{HookDef, OnFailure, Phase, PluginDef, PluginLimits};
pub use types::{
    AppDef, CheckDef, FieldDef, FieldType, I18n, IndexDef, ModelDef, OnDelete, ParentDef, RESERVED,
    RESERVED_APP_KEYS,
    RefTarget, RollupDef, STANDARD_VERBS, ViewDef, ViewKind, ViewSection, system_column_type,
};
pub use validate::{MAX_IDENT, column_type, dependency_order, validate_app, validate_apps};
