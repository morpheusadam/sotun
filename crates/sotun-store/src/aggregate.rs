//! Request and result types of the store's `aggregate` operation (reports).

use serde_json::Value;
use sotun_model::{Bucket, Filter, MeasureOp};

use crate::Record;

/// One grouping column.
#[derive(Debug, Clone)]
pub struct GroupSpec {
    /// Stored field or system column.
    pub field: String,
    /// Truncate a `date`/`datetime` field to this bucket (UTC); the output is the bucket's first day.
    pub bucket: Option<Bucket>,
    /// Output column name.
    pub name: String,
}

/// One aggregated column.
#[derive(Debug, Clone)]
pub struct MeasureSpec {
    pub name: String,
    pub op: MeasureOp,
    /// Not needed for `count`.
    pub field: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct AggregateSpec {
    pub filter: Option<Filter>,
    pub include_archived: bool,
    pub group_by: Vec<GroupSpec>,
    pub measures: Vec<MeasureSpec>,
    /// Output column names, `-` prefix = descending. Default: the group columns, ascending.
    pub sort: Vec<String>,
    /// Maximum rows (clamped to 1..=10000).
    pub limit: u32,
    /// Also compute one row over the whole filtered set.
    pub totals: bool,
}

/// Rows keyed by output column name. `decimal`/`money` results are strings, counts are numbers.
#[derive(Debug, Clone, Default)]
pub struct AggregateResult {
    pub rows: Vec<Record>,
    pub totals: Option<Record>,
}

/// Highest `limit` an aggregate may return.
pub const MAX_AGGREGATE_ROWS: u32 = 10_000;

impl AggregateResult {
    /// The whole result as one JSON object `{rows, totals}` (`totals` omitted when absent).
    pub fn to_json(&self) -> Value {
        let mut o = serde_json::Map::new();
        o.insert(
            "rows".into(),
            Value::Array(self.rows.iter().cloned().map(Value::Object).collect()),
        );
        if let Some(t) = &self.totals {
            o.insert("totals".into(), Value::Object(t.clone()));
        }
        Value::Object(o)
    }
}
