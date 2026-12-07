//! Reports: the query capability `<app>.report.<key>` for every `reports/<key>.yaml`.
//!
//! The report's fixed `filter` and the caller's optional `filter` are combined with AND; the
//! caller's row scope and field masks apply exactly as for `list` (the store enforces them).

use std::sync::Arc;

use serde_json::Value;
use sotun_kernel::Ctx;
use sotun_model::{Filter, ModelDef, ReportDef};
use sotun_store::{AggregateSpec, GroupSpec, MeasureSpec, ModelRef, StoreHandle};
use sotun_types::{Error, Result};

use crate::access::access_for;
use crate::common::substitute;
use crate::crud::{invalid, object, unknown_keys};

/// Rows a report returns when neither it nor the caller sets a limit.
pub const DEFAULT_LIMIT: u32 = 1000;

pub async fn run(
    ctx: Ctx,
    key: String,
    m: ModelRef,
    model: Arc<ModelDef>,
    def: Arc<ReportDef>,
    input: Value,
) -> Result<Value> {
    let store = ctx.resource::<StoreHandle>()?;
    let cap = format!("{}.report.{key}", m.app);
    let a = access_for(&ctx, &cap, &model)?;
    let o = object(&input)?;
    unknown_keys(o, &["filter", "limit", "include_archived"])?;
    let p = &ctx.principal;

    let mut filters: Vec<Filter> = vec![];
    if let Some(f) = &def.filter {
        filters.push(substitute(f, p));
    }
    if let Some(f) = o.get("filter").filter(|f| !f.is_null()) {
        let parsed =
            Filter::from_value(f).map_err(|e| Error::bad_request("query.bad_filter").detail(e))?;
        filters.push(substitute(&parsed, p));
    }
    let limit = match o.get("limit").filter(|l| !l.is_null()) {
        Some(l) => l
            .as_u64()
            .filter(|n| *n >= 1)
            .ok_or_else(|| {
                invalid(
                    "/limit",
                    "validation.range",
                    "`limit` must be a positive integer",
                )
            })?
            .min(u32::MAX as u64) as u32,
        None => def.limit.unwrap_or(DEFAULT_LIMIT),
    }
    .min(sotun_store::aggregate::MAX_AGGREGATE_ROWS);
    let include_archived = match o.get("include_archived").filter(|b| !b.is_null()) {
        Some(b) => b.as_bool().ok_or_else(|| {
            invalid(
                "/include_archived",
                "validation.type",
                "expected true or false",
            )
        })?,
        None => false,
    };

    let spec = AggregateSpec {
        filter: if filters.is_empty() {
            None
        } else {
            Some(Filter::all(filters))
        },
        include_archived,
        group_by: def
            .group_by
            .iter()
            .map(|g| GroupSpec {
                field: g.field().to_string(),
                bucket: g.bucket(),
                name: g.column(),
            })
            .collect(),
        measures: def
            .measures
            .iter()
            .map(|(name, d)| MeasureSpec {
                name: name.clone(),
                op: d.op,
                field: d.field.clone(),
            })
            .collect(),
        sort: def.sort.clone(),
        limit,
        totals: def.totals,
    };
    Ok(store.aggregate(p, &m, &spec, &a).await?.to_json())
}
