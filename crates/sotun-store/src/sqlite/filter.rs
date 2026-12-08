//! SQLite flavour of the filter compiler: same filter language and error codes as the Postgres
//! one in `crate::sql`, but `?N` placeholders, `is not` for null-safe inequality, text-shaped
//! values (dates, instants, decimals) and no casts. Values only ever travel as bind parameters
//! (or as escaped literals inside CHECK constraints).

use std::cmp::Ordering;

use serde_json::Value;
use sotun_model::util::suggest;
use sotun_model::{FieldType, Filter, ModelDef, Op};
use sotun_types::{Error, Result};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};
use uuid::Uuid;

use crate::catalog::column_info;
use crate::coerce::filter_value;
use crate::names::q;
use crate::sql::{Bind, SortKey, Typed};

const MAX_DEPTH: usize = 24;
const MAX_IN: usize = 500;
/// SQLite refuses statements with more bound values than its variable limit (32766); stay far
/// below it so an oversized filter answers 422 instead of a database error.
const MAX_BINDS: usize = 5_000;

/// A value as SQLite stores it.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Null,
    Text(String),
    Int(i64),
}

impl Val {
    /// Escaped SQL literal, only for DDL (CHECK constraints, defaults).
    pub fn literal(&self) -> String {
        match self {
            Val::Null => "null".into(),
            Val::Int(n) => n.to_string(),
            Val::Text(s) => format!("'{}'", s.replace('\'', "''")),
        }
    }
}

/// Canonical instant: fixed-width UTC, so that text order is time order.
pub fn norm_instant(s: &str) -> Result<String> {
    let bad = || {
        Error::unprocessable("validation.db_constraint")
            .detail("the value is not a valid instant (an RFC 3339 timestamp with a zone)")
    };
    let t = OffsetDateTime::parse(&s.to_ascii_uppercase(), &Rfc3339).map_err(|_| bad())?;
    Ok(fmt_instant(t.to_offset(UtcOffset::UTC)))
}

pub fn fmt_instant(t: OffsetDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:06}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second(),
        t.microsecond()
    )
}

pub fn now_instant() -> String {
    fmt_instant(OffsetDateTime::now_utc())
}

/// Convert a typed parameter (built by `coerce`) into what SQLite stores.
pub fn to_val(t: &Typed) -> Result<Val> {
    Ok(match &t.bind {
        Bind::Null => Val::Null,
        Bind::I64(n) => Val::Int(*n),
        Bind::Bool(b) => Val::Int(i64::from(*b)),
        Bind::Json(v) => Val::Text(v.to_string()),
        Bind::Text(s) => match t.cast {
            "timestamptz" => Val::Text(norm_instant(s)?),
            "numeric" => Val::Text(s.trim_start_matches('+').to_string()),
            "uuid" => Val::Text(
                Uuid::parse_str(s)
                    .map(|u| u.to_string())
                    .unwrap_or_else(|_| s.clone()),
            ),
            _ => Val::Text(s.clone()),
        },
    })
}

/// Exact decimal comparison on text, without floats (the `sx_dec` collation).
pub fn dec_cmp(a: &str, b: &str) -> Ordering {
    fn parts(s: &str) -> (bool, &str, &str) {
        let s = s.trim();
        let (neg, body) = match s.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, s.strip_prefix('+').unwrap_or(s)),
        };
        let (int, frac) = body.split_once('.').unwrap_or((body, ""));
        let int = int.trim_start_matches('0');
        let frac = frac.trim_end_matches('0');
        // negative zero is zero
        (neg && !(int.is_empty() && frac.is_empty()), int, frac)
    }
    let numeric = |s: &str| {
        let b = s.trim().trim_start_matches(['-', '+']);
        !b.is_empty() && b.bytes().all(|c| c.is_ascii_digit() || c == b'.')
    };
    if !numeric(a) || !numeric(b) {
        return a.cmp(b);
    }
    let (na, ia, fa) = parts(a);
    let (nb, ib, fb) = parts(b);
    if na != nb {
        return if na {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    }
    let mag = ia
        .len()
        .cmp(&ib.len())
        .then_with(|| ia.cmp(ib))
        .then_with(|| fa.cmp(fb));
    if na { mag.reverse() } else { mag }
}

/// A decimal in the canonical output form of its field: no sign on zero, no leading zeros,
/// exactly `scale` fraction digits.
pub fn fmt_dec(s: &str, scale: u8) -> String {
    let s = s.trim();
    let (neg, body) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (int, frac) = body.split_once('.').unwrap_or((body, ""));
    let int = match int.trim_start_matches('0') {
        "" => "0",
        i => i,
    };
    let scale = scale as usize;
    let mut f = frac.to_string();
    if f.len() > scale {
        f.truncate(scale);
    }
    while f.len() < scale {
        f.push('0');
    }
    let zero = int == "0" && f.bytes().all(|c| c == b'0');
    let sign = if neg && !zero { "-" } else { "" };
    if scale == 0 {
        format!("{sign}{int}")
    } else {
        format!("{sign}{int}.{f}")
    }
}

/// Compiles a [`Filter`] against one model into SQLite SQL.
pub struct Compiler<'a> {
    pub model: &'a ModelDef,
    /// Render values as escaped literals instead of bind parameters (CHECK constraints).
    pub literal: bool,
    /// Table alias in front of columns (`r`), or empty for bare column names.
    pub alias: &'a str,
    /// User fields the caller may read; filtering on others is forbidden. `None` = unrestricted.
    pub allowed: Option<&'a [String]>,
    pub binds: &'a mut Vec<Val>,
}

impl Compiler<'_> {
    fn col(&self, name: &str) -> String {
        if self.alias.is_empty() {
            q(name)
        } else {
            format!("{}.{}", self.alias, q(name))
        }
    }

    fn val(&mut self, t: Typed) -> Result<String> {
        let v = to_val(&t)?;
        Ok(if self.literal {
            v.literal()
        } else {
            self.binds.push(v);
            format!("?{}", self.binds.len())
        })
    }

    pub fn compile(&mut self, f: &Filter) -> Result<String> {
        self.node(f, 0)
    }

    fn node(&mut self, f: &Filter, depth: usize) -> Result<String> {
        if self.binds.len() > MAX_BINDS {
            return Err(Error::unprocessable("filter.too_large")
                .detail("the filter compares against too many values"));
        }
        if depth > MAX_DEPTH {
            return Err(
                Error::unprocessable("filter.too_deep").detail("the filter is nested too deeply")
            );
        }
        match f {
            Filter::And(v) if v.is_empty() => Ok("1".into()),
            Filter::Or(v) if v.is_empty() => Ok("0".into()),
            Filter::And(v) => Ok(format!(
                "({})",
                v.iter()
                    .map(|x| self.node(x, depth + 1))
                    .collect::<Result<Vec<_>>>()?
                    .join(" and ")
            )),
            Filter::Or(v) => Ok(format!(
                "({})",
                v.iter()
                    .map(|x| self.node(x, depth + 1))
                    .collect::<Result<Vec<_>>>()?
                    .join(" or ")
            )),
            Filter::Not(x) => Ok(format!("(not {})", self.node(x, depth + 1)?)),
            Filter::Cmp { field, op, value } => self.cmp(field, *op, value),
        }
    }

    fn cmp(&mut self, field: &str, op: Op, value: &Value) -> Result<String> {
        let Some((ty, def)) = column_info(self.model, field) else {
            let hint = suggest(field, self.model.fields.keys().map(String::as_str))
                .map(|d| format!("did you mean `{d}`?"))
                .unwrap_or_else(|| "filters work on stored fields and system columns".into());
            return Err(Error::unprocessable("filter.unknown_field")
                .detail(format!("cannot filter on `{field}`: {hint}")));
        };
        if let (Some(allowed), Some(_)) = (self.allowed, def)
            && !allowed.iter().any(|a| a == field)
        {
            return Err(Error::forbidden("forbidden.field")
                .detail(format!("you may not filter on `{field}`")));
        }
        let col = self.col(field);
        let bad = |msg: String| {
            Error::unprocessable("filter.bad_value")
                .detail(format!("`{field}` {}: {msg}", op.as_str()))
        };
        match op {
            Op::IsNull => {
                let want = value.as_bool().unwrap_or(true);
                Ok(format!("{col} is {}null", if want { "" } else { "not " }))
            }
            Op::Eq | Op::Ne if value.is_null() => Ok(format!(
                "{col} is {}null",
                if op == Op::Eq { "" } else { "not " }
            )),
            Op::Eq | Op::Ne | Op::Lt | Op::Lte | Op::Gt | Op::Gte => {
                if matches!(op, Op::Lt | Op::Lte | Op::Gt | Op::Gte)
                    && matches!(ty, FieldType::Bool | FieldType::Json | FieldType::File)
                {
                    return Err(bad("ordering is not defined for this field type".into()));
                }
                let t = filter_value(ty, def, value).map_err(bad)?;
                let p = self.val(t)?;
                Ok(match op {
                    Op::Eq => format!("{col} = {p}"),
                    Op::Ne => format!("{col} is not {p}"),
                    Op::Lt => format!("{col} < {p}"),
                    Op::Lte => format!("{col} <= {p}"),
                    Op::Gt => format!("{col} > {p}"),
                    _ => format!("{col} >= {p}"),
                })
            }
            Op::In | Op::Nin => {
                let Some(arr) = value.as_array() else {
                    return Err(bad("takes a list".into()));
                };
                if arr.len() > MAX_IN {
                    return Err(bad(format!("takes at most {MAX_IN} values")));
                }
                let has_null = arr.iter().any(Value::is_null);
                let mut ps = vec![];
                for v in arr.iter().filter(|v| !v.is_null()) {
                    let t = filter_value(ty, def, v).map_err(bad)?;
                    ps.push(self.val(t)?);
                }
                let list = ps.join(", ");
                Ok(match (op == Op::In, ps.is_empty(), has_null) {
                    (true, true, false) => "0".into(),
                    (true, true, true) => format!("{col} is null"),
                    (true, false, false) => format!("{col} in ({list})"),
                    (true, false, true) => format!("({col} in ({list}) or {col} is null)"),
                    (false, true, false) => "1".into(),
                    (false, true, true) => format!("{col} is not null"),
                    (false, false, false) => format!("({col} is null or {col} not in ({list}))"),
                    (false, false, true) => {
                        format!("({col} is not null and {col} not in ({list}))")
                    }
                })
            }
            Op::Like | Op::Ilike => {
                if !ty.is_textual() {
                    return Err(bad("pattern matching works on text fields only".into()));
                }
                let t = filter_value(ty, def, value).map_err(bad)?;
                if t.cast != "text" || matches!(t.bind, Bind::Null) {
                    return Err(bad("needs a text pattern".into()));
                }
                let p = self.val(t)?;
                Ok(if op == Op::Like {
                    format!("{col} like {p} escape '\\'")
                } else {
                    format!("lower({col}) like lower({p}) escape '\\'")
                })
            }
        }
    }
}

/// Keyset condition "the row sorts after the cursor", null-aware (nulls sort last).
pub fn keyset(
    keys: &[SortKey],
    vals: &[Value],
    binds: &mut Vec<Val>,
    model: &ModelDef,
) -> Result<String> {
    let bad =
        || Error::bad_request("cursor.invalid").detail("the cursor does not match this query");
    if keys.len() != vals.len() {
        return Err(bad());
    }
    let mut typed: Vec<Option<Val>> = vec![];
    for (k, v) in keys.iter().zip(vals) {
        if v.is_null() {
            typed.push(None);
        } else {
            let def = column_info(model, &k.name).and_then(|x| x.1);
            let t = filter_value(k.ty, def, v).map_err(|_| bad())?;
            typed.push(Some(to_val(&t).map_err(|_| bad())?));
        }
    }
    let col = |k: &SortKey| format!("r.{}", q(&k.name));
    let mut push = |v: &Val| {
        binds.push(v.clone());
        format!("?{}", binds.len())
    };
    let mut ors: Vec<String> = vec![];
    for i in 0..keys.len() {
        let mut ands: Vec<String> = vec![];
        for j in 0..i {
            ands.push(match &typed[j] {
                None => format!("{} is null", col(&keys[j])),
                Some(v) => format!("{} = {}", col(&keys[j]), push(v)),
            });
        }
        match &typed[i] {
            None => continue,
            Some(v) => {
                let p = push(v);
                let c = col(&keys[i]);
                ands.push(if keys[i].desc {
                    format!("({c} < {p} or {c} is null)")
                } else {
                    format!("({c} > {p} or {c} is null)")
                });
            }
        }
        ors.push(format!("({})", ands.join(" and ")));
    }
    Ok(if ors.is_empty() {
        "0".into()
    } else {
        format!("({})", ors.join(" or "))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimals_compare_exactly() {
        assert_eq!(dec_cmp("12.5", "12.50"), Ordering::Equal);
        assert_eq!(dec_cmp("-0.00", "0"), Ordering::Equal);
        assert_eq!(dec_cmp("9", "10"), Ordering::Less);
        assert_eq!(dec_cmp("-9", "-10"), Ordering::Greater);
        assert_eq!(dec_cmp("-1", "1"), Ordering::Less);
        assert_eq!(dec_cmp("0.1", "0.09"), Ordering::Greater);
        assert_eq!(
            dec_cmp("12345678901234567890.01", "12345678901234567890.1"),
            Ordering::Less
        );
    }

    #[test]
    fn decimals_format_to_scale() {
        assert_eq!(fmt_dec("5", 2), "5.00");
        assert_eq!(fmt_dec("+007.5", 2), "7.50");
        assert_eq!(fmt_dec("-0.00", 2), "0.00");
        assert_eq!(fmt_dec("-0.5", 2), "-0.50");
        assert_eq!(fmt_dec("12", 0), "12");
    }

    #[test]
    fn instants_are_fixed_width_utc() {
        assert_eq!(
            norm_instant("2026-12-08T10:30:00+01:00").unwrap(),
            "2026-12-08T09:30:00.000000Z"
        );
        assert_eq!(
            norm_instant("2026-12-08t10:30:00.5z").unwrap(),
            "2026-12-08T10:30:00.500000Z"
        );
    }
}
