//! # sotun-store  (M2/M3 own this crate; M1 ships the trait)
//!
//! Generic record access for model tables. The Postgres implementation (M2) maps each model to
//! table `<app>_<model>` in schema `t_<tenant short id>` (schema-per-tenant, see
//! docs/DECISIONS.md D-003) and still runs inside a `sotun_db::Tx` (RLS defence in depth).
//!
//! Records travel as JSON objects keyed by field key, plus system columns
//! (`id`, `version`, `created_at`, `updated_at`, `archived_at`). `version` drives optimistic
//! concurrency: updates send the version they read; mismatch -> 412 `record.version_conflict`.

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sotun_types::{Principal, Result};
use uuid::Uuid;

pub type Record = Map<String, Value>;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Query {
    /// Filters: `[{ "field": "status", "op": "eq", "value": "new" }]`; ops: eq, ne, lt, lte,
    /// gt, gte, in, like, is_null.
    #[serde(default)]
    pub filter: Vec<Filter>,
    /// `["-created_at", "name"]`.
    #[serde(default)]
    pub sort: Vec<String>,
    #[serde(default)]
    pub fields: Vec<String>,
    #[serde(default)]
    pub limit: Option<u32>,
    /// Opaque keyset cursor from the previous page.
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub include_archived: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Filter {
    pub field: String,
    pub op: String,
    #[serde(default)]
    pub value: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Page {
    pub items: Vec<Record>,
    pub next_cursor: Option<String>,
}

/// Address of a model: `crm.lead`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelRef {
    pub app: String,
    pub model: String,
}

impl ModelRef {
    pub fn parse(s: &str) -> Option<Self> {
        let (a, m) = s.split_once('.')?;
        Some(Self { app: a.into(), model: m.into() })
    }
    pub fn table(&self) -> String {
        format!("{}_{}", self.app, self.model)
    }
}

/// Every method runs as `p` (tenant scope + RLS). Implementations must be object-safe.
pub trait RecordStore: Send + Sync + 'static {
    fn list<'a>(&'a self, p: &'a Principal, m: &'a ModelRef, q: &'a Query) -> BoxFuture<'a, Result<Page>>;
    fn get<'a>(&'a self, p: &'a Principal, m: &'a ModelRef, id: Uuid) -> BoxFuture<'a, Result<Record>>;
    fn create<'a>(&'a self, p: &'a Principal, m: &'a ModelRef, data: Record) -> BoxFuture<'a, Result<Record>>;
    fn update<'a>(&'a self, p: &'a Principal, m: &'a ModelRef, id: Uuid, version: i64, patch: Record) -> BoxFuture<'a, Result<Record>>;
    /// Soft delete (`archived_at`) when the model archives, else hard delete.
    fn delete<'a>(&'a self, p: &'a Principal, m: &'a ModelRef, id: Uuid, version: i64) -> BoxFuture<'a, Result<()>>;
}
