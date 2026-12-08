//! `aggregate` on SQLite: reports. SQLite has no exact decimal type, so the filtered rows are read
//! (only the columns the report needs) and grouped in Rust with exact integer-scaled decimal
//! arithmetic. Scope, tenant and the read allow-list apply exactly like in `list`.
//! Same error codes and output shapes as the Postgres edition (`pg/aggregate.rs`).
//!
//! Honest limit: the whole filtered set is held in memory while grouping. Fine for the local and
//! desktop sizes this backend targets; a million-row report belongs on Postgres.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use serde_json::Value;
use sotun_model::util::suggest;
use sotun_model::{FieldType, MeasureOp, ModelDef};
use sotun_types::{Error, Principal, Result};

use super::filter::{Compiler, Val, dec_cmp};
use super::{Db, SqliteStore, decode_col, q, readable, scale_of, scope_sql};
use crate::aggregate::{AggregateResult, AggregateSpec, MAX_AGGREGATE_ROWS};

/// Reports group in memory, so they read at most this many records (the Postgres edition
/// groups in the database and has no such bound).
pub(super) const MAX_REPORT_SOURCE_ROWS: usize = 250_000;
use crate::catalog::{ModelRef, column_info};
use crate::{Access, Record};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Num,
    Dec,
    Bool,
    Text,
}

fn kind_of(ty: FieldType) -> Kind {
    match ty {
        FieldType::Int => Kind::Num,
        FieldType::Decimal | FieldType::Money => Kind::Dec,
        FieldType::Bool => Kind::Bool,
        _ => Kind::Text,
    }
}

struct GCol {
    name: String,
    field: String,
    ty: FieldType,
    scale: u8,
    bucket: Option<&'static str>,
    kind: Kind,
}

struct MCol {
    name: String,
    op: MeasureOp,
    /// field, type, scale
    field: Option<(String, FieldType, u8)>,
    kind: Kind,
}

fn unknown(field: &str, model: &ModelDef) -> Error {
    let hint = suggest(field, model.fields.keys().map(String::as_str))
        .map(|d| format!("did you mean `{d}`?"))
        .unwrap_or_else(|| "reports work on stored fields and system columns".into());
    Error::unprocessable("report.unknown_field")
        .detail(format!("cannot report on `{field}`: {hint}"))
}

/// The column's type when a report may use it: a system column or a stored, readable field.
fn report_column(model: &ModelDef, a: &Access, field: &str) -> Result<FieldType> {
    let Some((ty, def)) = column_info(model, field) else {
        return Err(unknown(field, model));
    };
    if let Some(d) = def {
        if !d.is_stored() {
            return Err(unknown(field, model));
        }
        if !readable(a, field) {
            return Err(
                Error::forbidden("forbidden.field").detail(format!("you may not read `{field}`"))
            );
        }
    }
    Ok(ty)
}

// ------------------------------------------------------------------ exact decimal arithmetic

/// Working scale of the decimal accumulators (fraction digits).
const WORK: u32 = 12;

fn too_large() -> Error {
    Error::unprocessable("report.too_large")
        .detail("a number in this report is too large to add up exactly")
}

fn pow10(n: u32) -> Result<i128> {
    10_i128.checked_pow(n).ok_or_else(too_large)
}

/// `"-12.50"` as (mantissa, scale).
pub(super) fn parse_dec(s: &str) -> Result<(i128, u32)> {
    let s = s.trim();
    let (neg, body) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (int, frac) = body.split_once('.').unwrap_or((body, ""));
    let digits = format!("{int}{frac}");
    if digits.is_empty() || digits.len() > 36 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(too_large());
    }
    let m: i128 = digits.parse().map_err(|_| too_large())?;
    Ok((if neg { -m } else { m }, frac.len() as u32))
}

/// Divide, rounding half away from zero (what `round()` does in SQL). `d` is positive.
fn round_div(n: i128, d: i128) -> i128 {
    let q = n / d;
    let r = n % d;
    if r.abs() * 2 >= d { q + n.signum() } else { q }
}

/// Mantissa at scale `from` to scale `to`, rounding when digits are dropped.
pub(super) fn rescale(m: i128, from: u32, to: u32) -> Result<i128> {
    match to.cmp(&from) {
        Ordering::Equal => Ok(m),
        Ordering::Greater => m.checked_mul(pow10(to - from)?).ok_or_else(too_large),
        Ordering::Less => Ok(round_div(m, pow10(from - to)?)),
    }
}

/// `1250` at scale 2 as `"12.50"`.
pub(super) fn fmt_mant(m: i128, scale: u32) -> String {
    let abs = m.unsigned_abs();
    let sign = if m < 0 { "-" } else { "" };
    if scale == 0 {
        return format!("{sign}{abs}");
    }
    let p = 10_u128.pow(scale);
    format!("{sign}{}.{:0w$}", abs / p, abs % p, w = scale as usize)
}

// ------------------------------------------------------------------ accumulators

enum Acc {
    Count(i64),
    Distinct(HashSet<String>),
    SumInt(i128),
    SumDec(i128, u32),
    Avg(i128, i64, u32),
    Ext {
        best: Option<Value>,
        max: bool,
        kind: Kind,
    },
}

impl Acc {
    fn new(m: &MCol) -> Acc {
        let scale = m.field.as_ref().map_or(6, |f| u32::from(f.2));
        match m.op {
            MeasureOp::Count => Acc::Count(0),
            MeasureOp::CountDistinct => Acc::Distinct(HashSet::new()),
            MeasureOp::Sum if matches!(m.field, Some((_, FieldType::Int, _))) => Acc::SumInt(0),
            MeasureOp::Sum => Acc::SumDec(0, scale),
            MeasureOp::Avg => Acc::Avg(0, 0, scale),
            MeasureOp::Min => Acc::Ext {
                best: None,
                max: false,
                kind: m.kind,
            },
            MeasureOp::Max => Acc::Ext {
                best: None,
                max: true,
                kind: m.kind,
            },
        }
    }

    fn add(&mut self, v: &Value) -> Result<()> {
        match self {
            Acc::Count(n) => *n += 1,
            Acc::Distinct(set) => {
                if !v.is_null() {
                    set.insert(v.to_string());
                }
            }
            Acc::SumInt(s) => {
                if let Some(i) = v.as_i64() {
                    *s += i128::from(i);
                }
            }
            Acc::SumDec(s, scale) => {
                if let Some(t) = v.as_str() {
                    let (m, sc) = parse_dec(t)?;
                    let w = WORK.max(*scale);
                    *s = s.checked_add(rescale(m, sc, w)?).ok_or_else(too_large)?;
                }
            }
            Acc::Avg(s, n, scale) => {
                let w = WORK.max(*scale);
                let add = match v {
                    Value::String(t) => {
                        let (m, sc) = parse_dec(t)?;
                        Some(rescale(m, sc, w)?)
                    }
                    Value::Number(num) => num.as_i64().map(|i| i128::from(i) * 10_i128.pow(w)),
                    _ => None,
                };
                if let Some(a) = add {
                    *s = s.checked_add(a).ok_or_else(too_large)?;
                    *n += 1;
                }
            }
            Acc::Ext { best, max, kind } => {
                if v.is_null() {
                    return Ok(());
                }
                let better = match best {
                    None => true,
                    Some(b) => {
                        let o = cmp_nonnull(*kind, v, b);
                        if *max {
                            o == Ordering::Greater
                        } else {
                            o == Ordering::Less
                        }
                    }
                };
                if better {
                    *best = Some(v.clone());
                }
            }
        }
        Ok(())
    }

    fn finish(&self) -> Result<Value> {
        Ok(match self {
            Acc::Count(n) => Value::from(*n),
            Acc::Distinct(set) => Value::from(set.len() as i64),
            Acc::SumInt(s) => Value::from(i64::try_from(*s).map_err(|_| too_large())?),
            Acc::SumDec(s, scale) => {
                let w = WORK.max(*scale);
                Value::String(fmt_mant(rescale(*s, w, *scale)?, *scale))
            }
            Acc::Avg(s, n, scale) => {
                if *n == 0 {
                    Value::Null
                } else {
                    let w = WORK.max(*scale);
                    let num = s.checked_mul(pow10(*scale)?).ok_or_else(too_large)?;
                    let den = pow10(w)?
                        .checked_mul(i128::from(*n))
                        .ok_or_else(too_large)?;
                    Value::String(fmt_mant(round_div(num, den), *scale))
                }
            }
            Acc::Ext { best, .. } => best.clone().unwrap_or(Value::Null),
        })
    }
}

fn cmp_nonnull(kind: Kind, a: &Value, b: &Value) -> Ordering {
    match kind {
        Kind::Num => a.as_i64().cmp(&b.as_i64()),
        Kind::Dec => dec_cmp(a.as_str().unwrap_or(""), b.as_str().unwrap_or("")),
        Kind::Bool => a.as_bool().cmp(&b.as_bool()),
        Kind::Text => a.as_str().unwrap_or("").cmp(b.as_str().unwrap_or("")),
    }
}

/// Start of the bucket (UTC) as `YYYY-MM-DD`; `v` is a stored date or instant.
fn bucket_start(v: &Value, bucket: &str) -> Value {
    let Some(s) = v.as_str() else {
        return Value::Null;
    };
    // `get` (not slicing): a stray multi-byte character must give NULL, never a panic
    let (Some(ys), Some(ms), Some(ds)) = (s.get(0..4), s.get(5..7), s.get(8..10)) else {
        return Value::Null;
    };
    let (Ok(y), Ok(m), Ok(d)) = (ys.parse::<i32>(), ms.parse::<u8>(), ds.parse::<u8>()) else {
        return Value::Null;
    };
    let Ok(month) = time::Month::try_from(m) else {
        return Value::Null;
    };
    let Ok(date) = time::Date::from_calendar_date(y, month, d) else {
        return Value::Null;
    };
    let (y, m, d) = match bucket {
        "week" => {
            let back = i64::from(date.weekday().number_days_from_monday());
            let Some(mon) = date.checked_sub(time::Duration::days(back)) else {
                return Value::Null;
            };
            (mon.year(), u8::from(mon.month()), mon.day())
        }
        "month" => (y, m, 1),
        "quarter" => (y, (m - 1) / 3 * 3 + 1, 1),
        "year" => (y, 1, 1),
        _ => (y, m, d),
    };
    Value::String(format!("{y:04}-{m:02}-{d:02}"))
}

impl SqliteStore {
    pub(super) async fn aggregate_impl(
        &self,
        p: &Principal,
        m: &ModelRef,
        spec: &AggregateSpec,
        a: &Access,
    ) -> Result<AggregateResult> {
        let tenant = self.ensure(p).await?;
        let (_, model) = self.catalog.model(m)?;

        let mut names: Vec<String> = vec![];
        let mut check_name = |name: &str| -> Result<()> {
            if names.iter().any(|n| n == name) {
                return Err(Error::unprocessable("report.duplicate_column")
                    .detail(format!("the output column `{name}` is defined twice")));
            }
            names.push(name.to_string());
            Ok(())
        };

        let mut groups: Vec<GCol> = vec![];
        for g in &spec.group_by {
            let ty = report_column(model, a, &g.field)?;
            if matches!(ty, FieldType::Json | FieldType::File) {
                return Err(Error::unprocessable("report.bad_group")
                    .detail(format!("`{}` holds JSON and cannot be grouped", g.field)));
            }
            check_name(&g.name)?;
            let bucket = match g.bucket {
                Some(b) => {
                    if !matches!(ty, FieldType::Date | FieldType::Datetime) {
                        return Err(Error::unprocessable("report.bad_bucket").detail(format!(
                            "`{}` is not a date or datetime field, so it cannot be bucketed",
                            g.field
                        )));
                    }
                    Some(match b.as_str() {
                        "day" => "day",
                        "week" => "week",
                        "month" => "month",
                        "quarter" => "quarter",
                        _ => "year",
                    })
                }
                None => None,
            };
            groups.push(GCol {
                name: g.name.clone(),
                field: g.field.clone(),
                ty,
                scale: scale_of(model, &g.field),
                bucket,
                kind: if bucket.is_some() {
                    Kind::Text
                } else {
                    kind_of(ty)
                },
            });
        }

        let mut measures: Vec<MCol> = vec![];
        for ms in &spec.measures {
            check_name(&ms.name)?;
            measures.push(measure(model, a, ms.op, ms.field.as_deref(), &ms.name)?);
        }
        if groups.is_empty() && measures.is_empty() {
            return Err(Error::unprocessable("report.no_columns")
                .detail("a report needs at least one measure"));
        }

        // output column kinds, for ordering
        let kinds: Vec<(&str, Kind)> = groups
            .iter()
            .map(|g| (g.name.as_str(), g.kind))
            .chain(measures.iter().map(|x| (x.name.as_str(), x.kind)))
            .collect();
        let requested: Vec<String> = if spec.sort.is_empty() {
            groups.iter().map(|g| g.name.clone()).collect()
        } else {
            spec.sort.clone()
        };
        let mut order: Vec<(String, bool, Kind)> = vec![];
        for s in &requested {
            let (desc, name) = match s.strip_prefix('-') {
                Some(n) => (true, n),
                None => (false, s.strip_prefix('+').unwrap_or(s)),
            };
            let Some((_, kind)) = kinds.iter().find(|(n, _)| *n == name) else {
                let hint = suggest(name, kinds.iter().map(|(n, _)| *n))
                    .map(|d| format!("; did you mean `{d}`?"))
                    .unwrap_or_default();
                return Err(Error::bad_request("report.bad_sort")
                    .detail(format!("`{name}` is not a column of this report{hint}")));
            };
            order.push((name.to_string(), desc, *kind));
        }

        // the filtered rows, only the needed columns
        let mut binds = vec![Val::Text(tenant.to_string())];
        let mut conds = vec!["r.\"tenant_id\" = ?1".to_string()];
        if !spec.include_archived {
            conds.push("r.\"archived_at\" is null".into());
        }
        if let Some(s) = scope_sql(model, a, &mut binds)? {
            conds.push(format!("({s})"));
        }
        if let Some(f) = &spec.filter {
            let s = Compiler {
                model,
                literal: false,
                alias: "r",
                allowed: a.read.as_deref(),
                binds: &mut binds,
            }
            .compile(f)?;
            conds.push(format!("({s})"));
        }
        let mut needed: Vec<&str> = vec!["id"];
        for f in groups.iter().map(|g| g.field.as_str()).chain(
            measures
                .iter()
                .filter_map(|x| x.field.as_ref().map(|f| f.0.as_str())),
        ) {
            if !needed.contains(&f) {
                needed.push(f);
            }
        }
        let sql = format!(
            "select {} from {} r where {} limit {}",
            needed
                .iter()
                .map(|f| format!("r.{}", q(f)))
                .collect::<Vec<_>>()
                .join(", "),
            q(&self.catalog.table(m)),
            conds.join(" and "),
            MAX_REPORT_SOURCE_ROWS + 1
        );
        let mut tx = self.pool.begin().await.db()?;
        let rows = bound!(sql, binds).fetch_all(&mut *tx).await.db()?;
        if rows.len() > MAX_REPORT_SOURCE_ROWS {
            return Err(Error::unprocessable("report.too_large").detail(format!(
                "the report would read more than {MAX_REPORT_SOURCE_ROWS} records; narrow it with a filter"
            )));
        }

        // group
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut out: Vec<(Vec<Value>, Vec<Acc>)> = vec![];
        let mut total: Vec<Acc> = measures.iter().map(Acc::new).collect();
        if groups.is_empty() {
            // the one row of an ungrouped report exists even with no records, and the records
            // must land in it (not in a second row with the same empty key)
            out.push((vec![], measures.iter().map(Acc::new).collect()));
            index.insert(Value::Array(vec![]).to_string(), 0);
        }
        for row in &rows {
            let mut key: Vec<Value> = Vec::with_capacity(groups.len());
            for g in &groups {
                let v = decode_col(row, &g.field, g.ty, g.scale)?;
                key.push(match g.bucket {
                    Some(b) => bucket_start(&v, b),
                    None => v,
                });
            }
            let k = Value::Array(key.clone()).to_string();
            let at = match index.get(&k) {
                Some(i) => *i,
                None => {
                    out.push((key, measures.iter().map(Acc::new).collect()));
                    index.insert(k, out.len() - 1);
                    out.len() - 1
                }
            };
            for (i, ms) in measures.iter().enumerate() {
                let v = match &ms.field {
                    Some((f, ty, scale)) => decode_col(row, f, *ty, *scale)?,
                    None => Value::Null,
                };
                out[at].1[i].add(&v)?;
                if spec.totals {
                    total[i].add(&v)?;
                }
            }
        }

        let mut result: Vec<Record> = Vec::with_capacity(out.len());
        for (key, accs) in &out {
            let mut rec = Record::new();
            for (g, v) in groups.iter().zip(key) {
                rec.insert(g.name.clone(), v.clone());
            }
            for (ms, acc) in measures.iter().zip(accs) {
                rec.insert(ms.name.clone(), acc.finish()?);
            }
            result.push(rec);
        }
        result.sort_by(|x, y| {
            for (name, desc, kind) in &order {
                let (vx, vy) = (&x[name.as_str()], &y[name.as_str()]);
                let o = match (vx.is_null(), vy.is_null()) {
                    (true, true) => Ordering::Equal,
                    (true, false) => return Ordering::Greater,
                    (false, true) => return Ordering::Less,
                    (false, false) => {
                        let o = cmp_nonnull(*kind, vx, vy);
                        if *desc { o.reverse() } else { o }
                    }
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
            Ordering::Equal
        });
        result.truncate(spec.limit.clamp(1, MAX_AGGREGATE_ROWS) as usize);

        let totals = if spec.totals && !measures.is_empty() {
            let mut rec = Record::new();
            for (ms, acc) in measures.iter().zip(&total) {
                rec.insert(ms.name.clone(), acc.finish()?);
            }
            Some(rec)
        } else {
            None
        };
        Ok(AggregateResult {
            rows: result,
            totals,
        })
    }
}

/// Validate one measure and resolve its field.
fn measure(
    model: &ModelDef,
    a: &Access,
    op: MeasureOp,
    field: Option<&str>,
    name: &str,
) -> Result<MCol> {
    if op == MeasureOp::Count {
        return Ok(MCol {
            name: name.to_string(),
            op,
            field: None,
            kind: Kind::Num,
        });
    }
    let Some(field) = field else {
        return Err(Error::unprocessable("report.missing_field")
            .detail(format!("`{}` needs a field", op.as_str())));
    };
    let ty = report_column(model, a, field)?;
    let numeric = matches!(ty, FieldType::Int | FieldType::Decimal | FieldType::Money);
    let bad = || {
        Error::unprocessable("report.bad_field").detail(format!(
            "`{}` cannot be applied to `{field}` ({})",
            op.as_str(),
            ty.as_str()
        ))
    };
    let kind = match op {
        MeasureOp::Count => Kind::Num,
        MeasureOp::CountDistinct => {
            if matches!(ty, FieldType::Json | FieldType::File) {
                return Err(bad());
            }
            Kind::Num
        }
        MeasureOp::Sum => {
            if !numeric {
                return Err(bad());
            }
            if ty == FieldType::Int {
                Kind::Num
            } else {
                Kind::Dec
            }
        }
        MeasureOp::Avg => {
            if !numeric {
                return Err(bad());
            }
            Kind::Dec
        }
        MeasureOp::Min | MeasureOp::Max => {
            if matches!(
                ty,
                FieldType::Json
                    | FieldType::File
                    | FieldType::Bool
                    | FieldType::Ref
                    | FieldType::Many2many
                    | FieldType::One2many
            ) {
                return Err(bad());
            }
            kind_of(ty)
        }
    };
    Ok(MCol {
        name: name.to_string(),
        op,
        field: Some((field.to_string(), ty, scale_of(model, field))),
        kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn buckets_start_on_the_right_day() {
        let at = |v: &str, b: &str| bucket_start(&json!(v), b);
        assert_eq!(
            at("2026-12-08T10:00:00.000000Z", "day"),
            json!("2026-12-08")
        );
        assert_eq!(at("2026-12-08", "week"), json!("2026-12-07"));
        assert_eq!(at("2026-12-08", "month"), json!("2026-12-01"));
        assert_eq!(at("2026-05-31", "quarter"), json!("2026-04-01"));
        assert_eq!(at("2026-12-08", "year"), json!("2026-01-01"));
    }

    #[test]
    fn odd_stored_values_give_null_and_never_panic() {
        // multi-byte text of a length that would split a character when sliced
        for v in [
            "ééééééé",
            "2026-é2-08xx",
            "abcdefghij",
            "2026-13-40",
            "",
            "x",
        ] {
            assert_eq!(bucket_start(&json!(v), "week"), Value::Null, "{v}");
        }
        assert_eq!(bucket_start(&json!(42), "day"), Value::Null);
        assert_eq!(bucket_start(&Value::Null, "day"), Value::Null);
        // a week that starts before the first representable day
        let _ = bucket_start(&json!("-9999-01-01"), "week");
        let _ = bucket_start(&json!("0000-01-01"), "week");
    }
}
