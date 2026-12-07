//! The filter language: one small AST shared by record queries, row scopes in policies,
//! `constraints` (database checks) and view filters.
//!
//! JSON/YAML forms (all parse to the same [`Filter`]):
//!
//! ```yaml
//! {field: amount, op: gt, value: 100}          # canonical comparison
//! {and: [ <filter>, ... ]}                      # also `or`; {not: <filter>}
//! {stage: won, amount: {gt: 100, lte: 900}}     # shorthand: keys are fields, AND-ed
//! {stage: [won, lost]}                          # array = `in`;  {email: null} = is null
//! [ <filter>, <filter> ]                        # array of filters = AND
//! ```
//!
//! Operators: `eq ne lt lte gt gte in nin like ilike is_null`. `like`/`ilike` use SQL wildcards
//! `%` and `_` (text types only). In policies a string value `"$user"` means the caller's user id.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sotun_types::FieldError;

use crate::types::{FieldType, ModelDef, system_column_type};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    In,
    Nin,
    Like,
    Ilike,
    IsNull,
}

impl Op {
    pub const ALL: &'static [&'static str] = &[
        "eq", "ne", "lt", "lte", "gt", "gte", "in", "nin", "like", "ilike", "is_null",
    ];

    pub fn parse(s: &str) -> Option<Op> {
        Some(match s {
            "eq" => Op::Eq,
            "ne" => Op::Ne,
            "lt" => Op::Lt,
            "lte" => Op::Lte,
            "gt" => Op::Gt,
            "gte" => Op::Gte,
            "in" => Op::In,
            "nin" => Op::Nin,
            "like" => Op::Like,
            "ilike" => Op::Ilike,
            "is_null" => Op::IsNull,
            _ => return None,
        })
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Op::Eq => "eq",
            Op::Ne => "ne",
            Op::Lt => "lt",
            Op::Lte => "lte",
            Op::Gt => "gt",
            Op::Gte => "gte",
            Op::In => "in",
            Op::Nin => "nin",
            Op::Like => "like",
            Op::Ilike => "ilike",
            Op::IsNull => "is_null",
        }
    }
}

/// A parsed filter. `And(vec![])` is "always true".
#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    Cmp { field: String, op: Op, value: Value },
    And(Vec<Filter>),
    Or(Vec<Filter>),
    Not(Box<Filter>),
}

impl Serialize for Filter {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(s)
    }
}

impl<'de> Deserialize<'de> for Filter {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Filter::from_value(&v).map_err(serde::de::Error::custom)
    }
}

impl Filter {
    /// AND of several filters (a single one is returned as is).
    pub fn all(mut parts: Vec<Filter>) -> Filter {
        if parts.len() == 1 {
            parts.remove(0)
        } else {
            Filter::And(parts)
        }
    }

    pub fn eq(field: &str, value: Value) -> Filter {
        Filter::Cmp {
            field: field.into(),
            op: Op::Eq,
            value,
        }
    }

    /// Canonical JSON form.
    pub fn to_value(&self) -> Value {
        match self {
            Filter::Cmp { field, op, value } => {
                json!({ "field": field, "op": op.as_str(), "value": value })
            }
            Filter::And(v) => json!({ "and": v.iter().map(Filter::to_value).collect::<Vec<_>>() }),
            Filter::Or(v) => json!({ "or": v.iter().map(Filter::to_value).collect::<Vec<_>>() }),
            Filter::Not(f) => json!({ "not": f.to_value() }),
        }
    }

    /// Parse any accepted form. The error names the position, e.g. `.and[1].op: ...`.
    pub fn from_value(v: &Value) -> Result<Filter, String> {
        parse(v, "")
    }

    /// Every field key mentioned.
    pub fn fields(&self) -> Vec<&str> {
        let mut out = vec![];
        self.walk(&mut |f| out.push(f));
        out
    }

    fn walk<'a>(&'a self, f: &mut dyn FnMut(&'a str)) {
        match self {
            Filter::Cmp { field, .. } => f(field),
            Filter::And(v) | Filter::Or(v) => v.iter().for_each(|x| x.walk(f)),
            Filter::Not(x) => x.walk(f),
        }
    }

    /// Does a record (a JSON object as the store returns it) satisfy the filter? A missing field
    /// counts as null; comparisons with null are false (as in SQL) except `is_null`.
    pub fn matches(&self, model: &ModelDef, rec: &Map<String, Value>) -> bool {
        match self {
            Filter::And(v) => v.iter().all(|f| f.matches(model, rec)),
            Filter::Or(v) => v.iter().any(|f| f.matches(model, rec)),
            Filter::Not(f) => !f.matches(model, rec),
            Filter::Cmp { field, op, value } => {
                let ty = system_column_type(field)
                    .or_else(|| model.fields.get(field).map(|f| f.ty))
                    .unwrap_or(FieldType::String);
                let cur = rec.get(field).unwrap_or(&Value::Null);
                let null = cur.is_null();
                let lhs = crate::expr::from_json(cur, ty);
                let rhs = |v: &Value| crate::expr::from_json(v, ty);
                let eq = |v: &Value| crate::expr::cmp_vals(&lhs, &rhs(v)) == Some(Ordering::Equal);
                let ord = || crate::expr::cmp_vals(&lhs, &rhs(value));
                match op {
                    Op::IsNull => value.as_bool().unwrap_or(true) == null,
                    _ if null => false,
                    Op::Eq => eq(value),
                    Op::Ne => !eq(value),
                    Op::Lt => ord() == Some(Ordering::Less),
                    Op::Lte => matches!(ord(), Some(Ordering::Less | Ordering::Equal)),
                    Op::Gt => ord() == Some(Ordering::Greater),
                    Op::Gte => matches!(ord(), Some(Ordering::Greater | Ordering::Equal)),
                    Op::In => value.as_array().is_some_and(|a| a.iter().any(eq)),
                    Op::Nin => value.as_array().is_some_and(|a| !a.iter().any(eq)),
                    Op::Like | Op::Ilike => match (cur.as_str(), value.as_str()) {
                        (Some(text), Some(pat)) => like(pat, text, *op == Op::Ilike),
                        _ => false,
                    },
                }
            }
        }
    }

    /// Replace `$name` string values using `vars` (e.g. `$user`). Unknown names stay as they are.
    pub fn substitute(&self, vars: &dyn Fn(&str) -> Option<Value>) -> Filter {
        fn sub(v: &Value, vars: &dyn Fn(&str) -> Option<Value>) -> Value {
            match v {
                Value::String(s) if s.starts_with('$') => {
                    vars(&s[1..]).unwrap_or_else(|| v.clone())
                }
                Value::Array(a) => Value::Array(a.iter().map(|x| sub(x, vars)).collect()),
                _ => v.clone(),
            }
        }
        match self {
            Filter::Cmp { field, op, value } => Filter::Cmp {
                field: field.clone(),
                op: *op,
                value: sub(value, vars),
            },
            Filter::And(v) => Filter::And(v.iter().map(|x| x.substitute(vars)).collect()),
            Filter::Or(v) => Filter::Or(v.iter().map(|x| x.substitute(vars)).collect()),
            Filter::Not(x) => Filter::Not(Box::new(x.substitute(vars))),
        }
    }

    /// Check field names, operator/type fit and value shapes against a model. Problems are pushed
    /// to `errs` with paths under `path`.
    pub fn validate(&self, model: &ModelDef, path: &str, errs: &mut Vec<FieldError>) {
        match self {
            Filter::And(v) | Filter::Or(v) => {
                let k = if matches!(self, Filter::And(_)) {
                    "and"
                } else {
                    "or"
                };
                for (i, x) in v.iter().enumerate() {
                    x.validate(model, &format!("{path}/{k}/{i}"), errs);
                }
            }
            Filter::Not(x) => x.validate(model, &format!("{path}/not"), errs),
            Filter::Cmp { field, op, value } => {
                let fp = format!("{path}/{field}");
                let ty = match column_type(model, field) {
                    Ok(t) => t,
                    Err(e) => {
                        errs.push(FieldError::new(fp, e.0, e.1).hint(e.2));
                        return;
                    }
                };
                if let Err(msg) = op_fits(*op, ty) {
                    errs.push(
                        FieldError::new(
                            format!("{fp}/{}", op.as_str()),
                            "filter.bad_operator",
                            msg,
                        )
                        .hint(op_hint(ty)),
                    );
                    return;
                }
                if let Err(msg) = value_shape(*op, ty, value) {
                    errs.push(FieldError::new(
                        format!("{fp}/{}", op.as_str()),
                        "filter.bad_value",
                        msg,
                    ));
                }
            }
        }
    }
}

/// SQL `LIKE`: `%` matches any run of characters, `_` exactly one.
fn like(pattern: &str, text: &str, ci: bool) -> bool {
    let fold = |s: &str| -> Vec<char> {
        if ci {
            s.to_lowercase().chars().collect()
        } else {
            s.chars().collect()
        }
    };
    let (p, t) = (fold(pattern), fold(text));
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '_' || (p[pi] != '%' && p[pi] == t[ti])) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '%' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '%' {
        pi += 1;
    }
    pi == p.len()
}

/// Type of a filterable column: a reserved column or a stored field. `Err((code, message, hint))`.
fn column_type(model: &ModelDef, field: &str) -> Result<FieldType, (&'static str, String, String)> {
    if let Some(t) = system_column_type(field) {
        return Ok(t);
    }
    match model.fields.get(field) {
        Some(f) if f.is_stored() => Ok(f.ty),
        Some(f) if f.is_virtual_computed() => Err((
            "filter.computed_field",
            format!("`{field}` is computed on read and cannot be filtered"),
            "filter on a stored field, or add `stored: true` to the computed field".into(),
        )),
        Some(_) => Err((
            "filter.relation_field",
            format!("`{field}` is a to-many relation and cannot be filtered"),
            "filter on the many2one field of the other model".into(),
        )),
        None => {
            let known: Vec<&str> = model
                .fields
                .keys()
                .map(|s| s.as_str())
                .chain(crate::types::RESERVED.iter().copied())
                .collect();
            Err((
                "filter.unknown_field",
                format!("no field `{field}`"),
                crate::util::suggest(field, known.iter().copied())
                    .map(|s| format!("did you mean `{s}`?"))
                    .unwrap_or_else(|| "use a field of the model".into()),
            ))
        }
    }
}

fn op_hint(ty: FieldType) -> String {
    format!(
        "operators for {}: {}",
        ty.as_str(),
        if ty.is_textual() {
            "eq ne in nin like ilike is_null (lt..gte compare alphabetically)"
        } else {
            "eq ne lt lte gt gte in nin is_null"
        }
    )
}

fn op_fits(op: Op, ty: FieldType) -> Result<(), String> {
    match op {
        Op::Like | Op::Ilike if !ty.is_textual() => Err(format!(
            "`{}` works on text fields only, not {}",
            op.as_str(),
            ty.as_str()
        )),
        Op::Lt | Op::Lte | Op::Gt | Op::Gte
            if matches!(ty, FieldType::Bool | FieldType::Json | FieldType::File) =>
        {
            Err(format!(
                "`{}` cannot compare {} values",
                op.as_str(),
                ty.as_str()
            ))
        }
        Op::Eq | Op::Ne | Op::In | Op::Nin if matches!(ty, FieldType::Json | FieldType::File) => {
            Err(format!(
                "`{}` is not supported on {} fields",
                op.as_str(),
                ty.as_str()
            ))
        }
        _ => Ok(()),
    }
}

fn scalar_fits(ty: FieldType, v: &Value) -> bool {
    if matches!(v, Value::String(s) if s.starts_with('$')) {
        return true; // variable, resolved later
    }
    match ty {
        t if t.is_textual() => v.is_string(),
        FieldType::Int => {
            v.is_i64() || v.is_u64() || v.as_str().is_some_and(|s| s.parse::<i64>().is_ok())
        }
        FieldType::Decimal | FieldType::Money => v.is_number() || v.is_string(),
        FieldType::Bool => v.is_boolean(),
        FieldType::Date | FieldType::Datetime | FieldType::Ref => v.is_string(),
        _ => true,
    }
}

fn value_shape(op: Op, ty: FieldType, v: &Value) -> Result<(), String> {
    match op {
        Op::IsNull => v
            .is_boolean()
            .then_some(())
            .ok_or_else(|| "`is_null` takes true or false".to_string()),
        Op::In | Op::Nin => match v {
            Value::Array(a) if !a.is_empty() && a.len() <= 500 => a
                .iter()
                .all(|x| scalar_fits(ty, x))
                .then_some(())
                .ok_or_else(|| format!("every list item must be a valid {} value", ty.as_str())),
            Value::Array(_) => Err("the list must have 1 to 500 items".into()),
            _ => Err(format!("`{}` takes a list", op.as_str())),
        },
        Op::Like | Op::Ilike => v
            .is_string()
            .then_some(())
            .ok_or_else(|| "pattern must be a string".to_string()),
        _ if v.is_null() => Err(format!(
            "`{}` cannot compare with null; use is_null",
            op.as_str()
        )),
        _ => scalar_fits(ty, v)
            .then_some(())
            .ok_or_else(|| format!("value is not a valid {}", ty.as_str())),
    }
}

fn parse(v: &Value, at: &str) -> Result<Filter, String> {
    match v {
        Value::Array(items) => {
            let mut parts = Vec::with_capacity(items.len());
            for (i, x) in items.iter().enumerate() {
                parts.push(parse(x, &format!("{at}[{i}]"))?);
            }
            Ok(Filter::And(parts))
        }
        Value::Object(m) => parse_object(m, at),
        _ => Err(format!(
            "{}: a filter is an object or a list of objects",
            loc(at)
        )),
    }
}

fn loc(at: &str) -> &str {
    if at.is_empty() { "filter" } else { at }
}

fn parse_list(v: &Value, at: &str) -> Result<Vec<Filter>, String> {
    let Value::Array(items) = v else {
        return Err(format!("{}: expected a list of filters", loc(at)));
    };
    items
        .iter()
        .enumerate()
        .map(|(i, x)| parse(x, &format!("{at}[{i}]")))
        .collect()
}

fn parse_object(m: &Map<String, Value>, at: &str) -> Result<Filter, String> {
    if m.len() == 1 {
        let (k, v) = m.iter().next().expect("len 1");
        match k.as_str() {
            "and" if v.is_array() => return Ok(Filter::And(parse_list(v, &format!("{at}.and"))?)),
            "or" if v.is_array() => return Ok(Filter::Or(parse_list(v, &format!("{at}.or"))?)),
            "not" if v.is_object() => {
                return Ok(Filter::Not(Box::new(parse(v, &format!("{at}.not"))?)));
            }
            _ => {}
        }
    }
    if let (Some(Value::String(field)), Some(Value::String(op))) = (m.get("field"), m.get("op")) {
        let extra = m
            .keys()
            .find(|k| !matches!(k.as_str(), "field" | "op" | "value"));
        if let Some(k) = extra {
            return Err(format!(
                "{}.{k}: unknown key in a comparison (allowed: field, op, value)",
                loc(at)
            ));
        }
        let Some(op) = Op::parse(op) else {
            return Err(format!(
                "{}.op: unknown operator `{op}`; use one of {}",
                loc(at),
                Op::ALL.join(", ")
            ));
        };
        let value = m.get("value").cloned().unwrap_or(if op == Op::IsNull {
            Value::Bool(true)
        } else {
            Value::Null
        });
        return Ok(Filter::Cmp {
            field: field.clone(),
            op,
            value,
        });
    }
    // shorthand: every key is a field name
    let mut parts = vec![];
    for (field, v) in m {
        match v {
            Value::Object(ops) if !ops.is_empty() && ops.keys().all(|k| Op::parse(k).is_some()) => {
                for (k, val) in ops {
                    parts.push(Filter::Cmp {
                        field: field.clone(),
                        op: Op::parse(k).expect("checked"),
                        value: val.clone(),
                    });
                }
            }
            Value::Object(ops) if !ops.is_empty() && ops.keys().any(|k| Op::parse(k).is_some()) => {
                let bad = ops.keys().find(|k| Op::parse(k).is_none()).expect("some");
                return Err(format!(
                    "{}.{field}.{bad}: unknown operator; use one of {}",
                    loc(at),
                    Op::ALL.join(", ")
                ));
            }
            Value::Object(_) => {
                return Err(format!(
                    "{}.{field}: expected a value or an operator object like {{gt: 5}}",
                    loc(at)
                ));
            }
            Value::Array(_) => parts.push(Filter::Cmp {
                field: field.clone(),
                op: Op::In,
                value: v.clone(),
            }),
            Value::Null => parts.push(Filter::Cmp {
                field: field.clone(),
                op: Op::IsNull,
                value: Value::Bool(true),
            }),
            _ => parts.push(Filter::Cmp {
                field: field.clone(),
                op: Op::Eq,
                value: v.clone(),
            }),
        }
    }
    Ok(Filter::all(parts))
}
