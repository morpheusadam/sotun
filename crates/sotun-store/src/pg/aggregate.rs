//! `aggregate`: group-by reports in SQL. Scope and the read allow-list are enforced exactly like in
//! `list`; numbers leave as strings (decimals) or JSON numbers (counts, integer sums).

use sotun_model::util::suggest;
use sotun_model::{FieldType, MeasureOp};
use sotun_types::{Error, Principal, Result};
use sqlx::AssertSqlSafe;

use super::{PgStore, readable, rec_of, scope_sql};
use crate::Record;
use crate::aggregate::{AggregateResult, AggregateSpec, MAX_AGGREGATE_ROWS};
use crate::catalog::{ModelRef, column_info};
use crate::names::q;
use crate::sql::{Compiler, Typed, apply, json_of};

/// One resolved output column.
struct Col {
    name: String,
    /// Expression in the select list (JSON-ready).
    select: String,
    /// Expression to order by (native type, so numbers sort as numbers).
    order: String,
    /// Expression to group by, for group columns only.
    group: Option<String>,
}

fn unknown(field: &str, model: &sotun_model::ModelDef) -> Error {
    let hint = suggest(field, model.fields.keys().map(String::as_str))
        .map(|d| format!("did you mean `{d}`?"))
        .unwrap_or_else(|| "reports work on stored fields and system columns".into());
    Error::unprocessable("report.unknown_field")
        .detail(format!("cannot report on `{field}`: {hint}"))
}

impl PgStore {
    pub(super) async fn aggregate_impl(
        &self,
        p: &Principal,
        m: &ModelRef,
        spec: &AggregateSpec,
        a: &crate::Access,
    ) -> Result<AggregateResult> {
        let (_, schema) = self.ensure(p).await?;
        let shape = self.shape(m, &schema)?;
        let model = shape.model;
        let mut cols: Vec<Col> = vec![];
        let check_name = |cols: &[Col], name: &str| -> Result<()> {
            if cols.iter().any(|c| c.name == name) {
                return Err(Error::unprocessable("report.duplicate_column")
                    .detail(format!("the output column `{name}` is defined twice")));
            }
            Ok(())
        };

        for g in &spec.group_by {
            let Some((ty, def)) = column_info(model, &g.field) else {
                return Err(unknown(&g.field, model));
            };
            if def.is_some() && !readable(a, &g.field) {
                return Err(Error::forbidden("forbidden.field")
                    .detail(format!("you may not read `{}`", g.field)));
            }
            if matches!(ty, FieldType::Json | FieldType::File) {
                return Err(Error::unprocessable("report.bad_group")
                    .detail(format!("`{}` holds JSON and cannot be grouped", g.field)));
            }
            check_name(&cols, &g.name)?;
            let col = format!("r.{}", q(&g.field));
            let (group, select, order) = match g.bucket {
                Some(b) => {
                    let base = match ty {
                        FieldType::Date => format!("{col}::timestamp"),
                        FieldType::Datetime => format!("({col} at time zone 'UTC')"),
                        _ => {
                            return Err(Error::unprocessable("report.bad_bucket").detail(format!(
                                "`{}` is not a date or datetime field, so it cannot be bucketed",
                                g.field
                            )));
                        }
                    };
                    let trunc = format!("date_trunc('{}', {base})", b.as_str());
                    (
                        trunc.clone(),
                        format!("to_char({trunc}, 'YYYY-MM-DD')"),
                        trunc,
                    )
                }
                None => (col.clone(), json_of(&col, ty), col),
            };
            cols.push(Col {
                name: g.name.clone(),
                select,
                order,
                group: Some(group),
            });
        }
        let ngroups = cols.len();

        for ms in &spec.measures {
            check_name(&cols, &ms.name)?;
            let (select, order) = measure_sql(model, a, ms.op, ms.field.as_deref())?;
            cols.push(Col {
                name: ms.name.clone(),
                select,
                order,
                group: None,
            });
        }
        if cols.is_empty() {
            return Err(Error::unprocessable("report.no_columns")
                .detail("a report needs at least one measure"));
        }

        // filter + scope
        let mut binds: Vec<Typed> = vec![];
        let mut conds: Vec<String> = vec![];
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
        let wh = if conds.is_empty() {
            String::new()
        } else {
            format!(" where {}", conds.join(" and "))
        };

        // ordering by output column names
        let mut order_parts: Vec<String> = vec![];
        let requested: Vec<String> = if spec.sort.is_empty() {
            cols.iter().take(ngroups).map(|c| c.name.clone()).collect()
        } else {
            spec.sort.clone()
        };
        for s in &requested {
            let (desc, name) = match s.strip_prefix('-') {
                Some(n) => (true, n),
                None => (false, s.strip_prefix('+').unwrap_or(s)),
            };
            let Some(c) = cols.iter().find(|c| c.name == name) else {
                let hint = suggest(name, cols.iter().map(|c| c.name.as_str()))
                    .map(|d| format!("; did you mean `{d}`?"))
                    .unwrap_or_default();
                return Err(Error::bad_request("report.bad_sort")
                    .detail(format!("`{name}` is not a column of this report{hint}")));
            };
            order_parts.push(format!(
                "{} {} nulls last",
                c.order,
                if desc { "desc" } else { "asc" }
            ));
        }
        let order = if order_parts.is_empty() {
            String::new()
        } else {
            format!(" order by {}", order_parts.join(", "))
        };
        let group = if ngroups == 0 {
            String::new()
        } else {
            format!(
                " group by {}",
                cols.iter()
                    .filter_map(|c| c.group.clone())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let limit = spec.limit.clamp(1, MAX_AGGREGATE_ROWS);
        let build = |cs: &[&Col]| {
            cs.iter()
                .map(|c| format!("'{}', {}", c.name.replace('\'', "''"), c.select))
                .collect::<Vec<_>>()
        };
        let all: Vec<&Col> = cols.iter().collect();
        let sql = format!(
            "select jsonb_build_object({}) as rec from {} r{wh}{group}{order} limit {limit}",
            build(&all).join(", "),
            shape.table()
        );
        // totals: the measures over the whole filtered set
        let totals_sql = (spec.totals && cols.len() > ngroups).then(|| {
            let ms: Vec<&Col> = cols.iter().skip(ngroups).collect();
            format!(
                "select jsonb_build_object({}) as rec from {} r{wh}",
                build(&ms).join(", "),
                shape.table()
            )
        });

        let mut tx = self.begin(p).await?;
        let rows = apply(sqlx::query(AssertSqlSafe(sql)), &binds)
            .fetch_all(tx.conn())
            .await?;
        let mut out: Vec<Record> = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(rec_of(r)?);
        }
        let totals = match totals_sql {
            Some(s) => {
                let row = apply(sqlx::query(AssertSqlSafe(s)), &binds)
                    .fetch_one(tx.conn())
                    .await?;
                Some(rec_of(&row)?)
            }
            None => None,
        };
        Ok(AggregateResult { rows: out, totals })
    }
}

/// `(select expression, order expression)` of one measure.
fn measure_sql(
    model: &sotun_model::ModelDef,
    a: &crate::Access,
    op: MeasureOp,
    field: Option<&str>,
) -> Result<(String, String)> {
    if op == MeasureOp::Count {
        return Ok(("count(*)".into(), "count(*)".into()));
    }
    let Some(field) = field else {
        return Err(Error::unprocessable("report.missing_field")
            .detail(format!("`{}` needs a field", op.as_str())));
    };
    let Some((ty, def)) = column_info(model, field) else {
        return Err(unknown(field, model));
    };
    if def.is_some() && !readable(a, field) {
        return Err(
            Error::forbidden("forbidden.field").detail(format!("you may not read `{field}`"))
        );
    }
    let col = format!("r.{}", q(field));
    let numeric = matches!(ty, FieldType::Int | FieldType::Decimal | FieldType::Money);
    let scale = def.map(|d| d.effective_scale()).unwrap_or(6);
    let bad = || {
        Error::unprocessable("report.bad_field").detail(format!(
            "`{}` cannot be applied to `{field}` ({})",
            op.as_str(),
            ty.as_str()
        ))
    };
    Ok(match op {
        MeasureOp::Count => unreachable!(),
        MeasureOp::CountDistinct => {
            if matches!(ty, FieldType::Json | FieldType::File) {
                return Err(bad());
            }
            let e = format!("count(distinct {col})");
            (e.clone(), e)
        }
        MeasureOp::Sum => {
            if !numeric {
                return Err(bad());
            }
            let e = format!("sum({col})");
            let sel = if ty == FieldType::Int {
                format!("coalesce({e}, 0)")
            } else {
                format!("round(coalesce({e}, 0), {scale})::text")
            };
            (sel, e)
        }
        MeasureOp::Avg => {
            if !numeric {
                return Err(bad());
            }
            let e = format!("avg({col})");
            (format!("round({e}, {scale})::text"), e)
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
            let f = if op == MeasureOp::Min { "min" } else { "max" };
            let e = format!("{f}({col})");
            (json_of(&e, ty), e)
        }
    })
}
