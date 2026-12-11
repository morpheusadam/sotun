//! Sotun record store: turns loaded model definitions into Postgres tables (one schema per
//! tenant) and serves records through the [`RecordStore`] trait.
//!
//! - [`ddl`]: the planner. Desired tables from the definitions against the live catalog, as an
//!   ordered list of steps (`sotun plan` prints it, `sotun migrate` applies it).
//! - [`PgStore`]: the Postgres implementation. Creates and migrates a tenant schema on first use,
//!   then runs every read and write inside a transaction that carries the RLS scope.
//! - Filters compile to parameterised SQL only; identifiers come from validated definitions and are
//!   always quoted.
//!
//! Rows never leave this crate as anything but JSON records: `Record` is a JSON object holding the
//! system columns (`id`, `tenant_id`, `created_at`, `created_by`, `updated_at`, `updated_by`,
//! `archived_at`, `version`) and the model fields. Money and decimals are strings.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::Value;
use sotun_model::Filter;
use sotun_types::{Door, Principal, Result};
use uuid::Uuid;

pub mod aggregate;
pub mod catalog;
pub mod coerce;
pub mod ddl;
pub mod names;
mod pg;
pub mod sql;
#[cfg(feature = "sqlite")]
mod sqlite;

pub use aggregate::{AggregateResult, AggregateSpec, GroupSpec, MeasureSpec};
pub use catalog::{Catalog, ModelRef};
pub use ddl::{Plan, Step, StepKind, plan_fresh};
pub use pg::{PgStore, STATEMENT_TIMEOUT_MS};
#[cfg(feature = "sqlite")]
pub use sqlite::SqliteStore;

/// One record as a JSON object.
pub type Record = serde_json::Map<String, Value>;

/// What the caller is allowed to touch, computed by the engine from the policies.
///
/// The store enforces it: `scope` is ANDed into every statement (and checked again on the
/// post-write row), `read` and `write` are allow-lists of user fields (`None` = all).
#[derive(Debug, Clone)]
pub struct Access {
    /// Row scope (the OR of the matching permits' `when`), `None` = every row of the tenant.
    pub scope: Option<Filter>,
    /// Readable user fields. System columns are always readable.
    pub read: Option<Vec<String>>,
    /// Writable user fields.
    pub write: Option<Vec<String>>,
    pub door: Door,
    pub request_id: Option<String>,
    /// Fields the engine itself writes in this call (workflow state, stored computed fields):
    /// exempt from the `readonly`, `compute` and `write` checks. Set only by engine code, never
    /// from caller input.
    pub engine_fields: Vec<String>,
    /// Set only for a sync push: the write replays a client operation (clock, op id, record id).
    pub stamp: Option<sotun_types::WriteStamp>,
}

impl Access {
    /// Unrestricted access through `door`.
    pub fn new(door: Door) -> Self {
        Self {
            scope: None,
            read: None,
            write: None,
            door,
            request_id: None,
            engine_fields: vec![],
            stamp: None,
        }
    }
}

/// Default and maximum page sizes.
pub const DEFAULT_LIMIT: u32 = 50;
pub const MAX_LIMIT: u32 = 200;

/// A list request.
#[derive(Debug, Clone, Default)]
pub struct Query {
    pub filter: Option<Filter>,
    /// Field names, `-` prefix = descending. Default: the model's `sort`, else `-created_at`.
    pub sort: Vec<String>,
    pub limit: Option<u32>,
    pub cursor: Option<String>,
    pub include_archived: bool,
    /// Full-text search over the model's `fulltext` fields (web-search syntax), ANDed with the filter.
    pub text: Option<String>,
    /// Output fields. Many2many/one2many id lists are only included when named here.
    pub fields: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default)]
pub struct Page {
    pub items: Vec<Record>,
    /// Pass back as `Query::cursor` for the next page; `None` on the last page.
    pub next_cursor: Option<String>,
}

/// Records of tenant model tables. Every call is one transaction scoped to the principal's tenant.
pub trait RecordStore: Send + Sync {
    /// Do any one-off work of the caller's workspace (creating its tables) now. A unit of work
    /// calls it before its transaction starts, so that work never waits for the unit's own locks.
    fn prepare<'a>(&'a self, _p: &'a Principal) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn list<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        q: &'a Query,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Page>>;

    fn get<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        id: Uuid,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Record>>;

    fn create<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        input: &'a Record,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Record>>;

    /// Patch the fields in `patch`. `version` is the version the caller read; a different current
    /// version fails with 412 `record.version_conflict`.
    fn update<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        id: Uuid,
        version: i64,
        patch: &'a Record,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Record>>;

    /// Archive (models with `archive: true`) or remove the record; returns the image before.
    /// The counter primitive: add `by` to the `int` field `field` of one record, atomically, and
    /// return the record as it is after the write (an empty value counts as 0). The row is locked
    /// before it is read, so concurrent callers queue and never get the same value or a version
    /// conflict. The lock lasts until the surrounding transaction ends: inside a unit of work take
    /// the number last. The write is a normal update (new version, audit, sync log).
    fn increment<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        id: Uuid,
        field: &'a str,
        by: i64,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Record>>;
    fn delete<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        id: Uuid,
        version: i64,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Record>>;

    /// Bring an archived record back.
    fn restore<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        id: Uuid,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<Record>>;

    /// Group and aggregate (reports). Scope and the read allow-list apply like in `list`.
    fn aggregate<'a>(
        &'a self,
        p: &'a Principal,
        m: &'a ModelRef,
        spec: &'a AggregateSpec,
        a: &'a Access,
    ) -> BoxFuture<'a, Result<AggregateResult>>;

    /// Tenants that have records (used by the job scheduler). Stores without a tenant list return none.
    fn tenants(&self) -> BoxFuture<'_, Result<Vec<Uuid>>> {
        Box::pin(async { Ok(vec![]) })
    }
}

/// The store as a kernel resource (resources are looked up by concrete type).
#[derive(Clone)]
pub struct StoreHandle(pub Arc<dyn RecordStore>);

impl std::ops::Deref for StoreHandle {
    type Target = dyn RecordStore;
    fn deref(&self) -> &Self::Target {
        &*self.0
    }
}

/// The patch of [`RecordStore::increment`], from the locked record.
/// Longest value copied into an audit row, in characters.
const AUDIT_VALUE_MAX: usize = 500;

/// Fields whose old and new values go into the update audit row: empty unless the model opted in
/// with `audit_values`.
pub(crate) fn audit_value_names<'a>(
    model: &sotun_model::ModelDef,
    names: &'a [String],
) -> Vec<&'a str> {
    use sotun_model::FieldType;
    if !(model.audit && model.audit_values) {
        return vec![];
    }
    names
        .iter()
        .filter(|n| {
            model.fields.get(n.as_str()).is_some_and(|f| {
                !matches!(
                    f.ty,
                    FieldType::File | FieldType::Json | FieldType::One2many
                )
            })
        })
        .map(String::as_str)
        .collect()
}

/// `{ field: [old, new] }` for the fields whose value really changed.
pub(crate) fn audit_changes(names: &[&str], before: &Record, after: &Record) -> Option<Value> {
    let clip = |v: Option<&Value>| match v {
        Some(Value::String(s)) if s.chars().count() > AUDIT_VALUE_MAX => {
            Value::String(s.chars().take(AUDIT_VALUE_MAX).chain(['…']).collect())
        }
        Some(v) => v.clone(),
        None => Value::Null,
    };
    let changed: serde_json::Map<String, Value> = names
        .iter()
        .filter(|n| before.get(**n) != after.get(**n))
        .map(|n| {
            let pair = vec![clip(before.get(*n)), clip(after.get(*n))];
            ((*n).to_string(), Value::Array(pair))
        })
        .collect();
    (!changed.is_empty()).then_some(Value::Object(changed))
}

fn counter_patch(
    model: &sotun_model::ModelDef,
    current: &Record,
    field: &str,
    by: i64,
) -> Result<(i64, Record)> {
    let is_int = model
        .fields
        .get(field)
        .is_some_and(|f| f.ty == sotun_model::FieldType::Int);
    let value = current.get(field);
    // a field the caller may not read is absent, never silently 0
    if !is_int || value.is_none() {
        return Err(
            sotun_types::Error::unprocessable("validation.not_a_counter")
                .detail(format!("`{field}` is not a readable int field")),
        );
    }
    let next = value
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .checked_add(by)
        .ok_or_else(|| sotun_types::Error::unprocessable("validation.counter_overflow"))?;
    let version = current
        .get("version")
        .and_then(Value::as_i64)
        .ok_or_else(sotun_types::Error::internal)?;
    let mut patch = Record::new();
    patch.insert(field.to_string(), Value::from(next));
    Ok((version, patch))
}
