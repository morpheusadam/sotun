//! SQL building blocks: typed bind parameters, the filter compiler (parameter mode for queries,
//! literal mode for CHECK constraints) and record/sort expressions.
//!
//! Safety rule: identifiers only ever come from loaded definitions (validated keys) and are
//! quoted; values only ever travel as bind parameters (or, for DDL, as escaped literals).

use serde_json::Value;
use sotun_model::util::suggest;
use sotun_model::{AppDef, FieldDef, FieldType, Filter, ModelDef, Op};
use sotun_types::{Error, Result};
use sqlx::postgres::{PgArguments, Postgres};

use crate::catalog::{Catalog, Target, column_info};
use crate::coerce::filter_value;
use crate::names::{join_table, q, qt};

#[derive(Debug, Clone)]
pub enum Bind {
    Text(String),
    I64(i64),
    Bool(bool),
    Json(Value),
    Null,
}

/// A bind parameter plus the SQL type it is cast to (`$1::uuid`).
#[derive(Debug, Clone)]
pub struct Typed {
    pub bind: Bind,
    pub cast: &'static str,
}

impl Typed {
    pub fn null(cast: &'static str) -> Self {
        Self {
            bind: Bind::Null,
            cast,
        }
    }
    pub fn text(s: &str, cast: &'static str) -> Self {
        Self {
            bind: Bind::Text(s.to_string()),
            cast,
        }
    }
    pub fn int(n: i64) -> Self {
        Self {
            bind: Bind::I64(n),
            cast: "bigint",
        }
    }
    pub fn boolean(b: bool) -> Self {
        Self {
            bind: Bind::Bool(b),
            cast: "boolean",
        }
    }
    pub fn json(v: Value) -> Self {
        Self {
            bind: Bind::Json(v),
            cast: "jsonb",
        }
    }
    /// Escaped SQL literal, only for DDL (CHECK constraints, defaults).
    pub fn literal(&self) -> String {
        let esc = |s: &str| s.replace('\'', "''");
        match &self.bind {
            Bind::Text(s) => format!("'{}'::{}", esc(s), self.cast),
            Bind::I64(n) => format!("({n})::bigint"),
            Bind::Bool(b) => (if *b { "true" } else { "false" }).to_string(),
            Bind::Json(v) => format!("'{}'::jsonb", esc(&v.to_string())),
            Bind::Null => format!("null::{}", self.cast),
        }
    }
}

type PgQuery<'q> = sqlx::query::Query<'q, Postgres, PgArguments>;

/// Bind every parameter in order.
pub fn apply<'q>(mut qy: PgQuery<'q>, binds: &[Typed]) -> PgQuery<'q> {
    for t in binds {
        qy = match &t.bind {
            Bind::Text(s) => qy.bind(s.clone()),
            Bind::I64(n) => qy.bind(*n),
            Bind::Bool(b) => qy.bind(*b),
            Bind::Json(v) => qy.bind(v.clone()),
            // the null takes the type its value would have: the connection caches the statement with
            // the parameter types of its first run, and JSON sent to a text parameter is refused
            Bind::Null => match t.cast {
                "jsonb" => qy.bind(Option::<Value>::None),
                "bigint" => qy.bind(Option::<i64>::None),
                "boolean" => qy.bind(Option::<bool>::None),
                _ => qy.bind(Option::<String>::None),
            },
        };
    }
    qy
}

/// Push a parameter and return its placeholder.
pub fn push(binds: &mut Vec<Typed>, t: Typed) -> String {
    let cast = t.cast;
    binds.push(t);
    format!("${}::{}", binds.len(), cast)
}

const MAX_DEPTH: usize = 24;
const MAX_IN: usize = 500;

/// Compiles a [`Filter`] against one model.
pub struct Compiler<'a> {
    pub model: &'a ModelDef,
    /// Render values as escaped literals instead of bind parameters (CHECK constraints).
    pub literal: bool,
    /// Table alias in front of columns (`r`), or empty for bare column names.
    pub alias: &'a str,
    /// User fields the caller may read; filtering on others is forbidden. `None` = unrestricted.
    pub allowed: Option<&'a [String]>,
    pub binds: &'a mut Vec<Typed>,
}

impl Compiler<'_> {
    fn col(&self, name: &str) -> String {
        if self.alias.is_empty() {
            q(name)
        } else {
            format!("{}.{}", self.alias, q(name))
        }
    }

    fn val(&mut self, t: Typed) -> String {
        if self.literal {
            t.literal()
        } else {
            push(self.binds, t)
        }
    }

    pub fn compile(&mut self, f: &Filter) -> Result<String> {
        self.node(f, 0)
    }

    fn node(&mut self, f: &Filter, depth: usize) -> Result<String> {
        if depth > MAX_DEPTH {
            return Err(
                Error::unprocessable("filter.too_deep").detail("the filter is nested too deeply")
            );
        }
        match f {
            Filter::And(v) if v.is_empty() => Ok("true".into()),
            Filter::Or(v) if v.is_empty() => Ok("false".into()),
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
                let p = self.val(t);
                Ok(match op {
                    Op::Eq => format!("{col} = {p}"),
                    Op::Ne => format!("{col} is distinct from {p}"),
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
                    ps.push(self.val(t));
                }
                let list = ps.join(", ");
                Ok(match (op == Op::In, ps.is_empty(), has_null) {
                    (true, true, false) => "false".into(),
                    (true, true, true) => format!("{col} is null"),
                    (true, false, false) => format!("{col} in ({list})"),
                    (true, false, true) => format!("({col} in ({list}) or {col} is null)"),
                    (false, true, false) => "true".into(),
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
                let p = self.val(t);
                Ok(format!(
                    "{col} {} {p}",
                    if op == Op::Like { "like" } else { "ilike" }
                ))
            }
        }
    }
}

/// Column expression that yields the JSON representation of a stored column.
pub fn json_of(col: &str, ty: FieldType) -> String {
    match ty {
        FieldType::Ref | FieldType::Decimal | FieldType::Money => format!("{col}::text"),
        FieldType::Date => format!("to_char({col}, 'YYYY-MM-DD')"),
        FieldType::Datetime => {
            format!("to_char({col} at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')")
        }
        _ => col.to_string(),
    }
}

/// System columns in output order.
pub const SYSTEM_COLUMNS: [&str; 8] = [
    "id",
    "tenant_id",
    "created_at",
    "created_by",
    "updated_at",
    "updated_by",
    "archived_at",
    "version",
];

/// Everything needed to build SQL for one model in one tenant schema.
pub struct Shape<'a> {
    pub catalog: &'a Catalog,
    pub schema: &'a str,
    pub app: &'a AppDef,
    pub model_key: &'a str,
    pub model: &'a ModelDef,
}

impl Shape<'_> {
    pub fn table(&self) -> String {
        qt(self.schema, &self.app.table_name(self.model_key))
    }

    fn relation_expr(&self, key: &str, f: &FieldDef) -> Option<String> {
        match f.ty {
            FieldType::Many2many => {
                let j = qt(self.schema, &join_table(&self.app.app, self.model_key, key));
                Some(format!(
                    "coalesce((select jsonb_agg(x.\"right_id\") from (select \"right_id\" from {j} where \"left_id\" = r.\"id\" order by \"right_id\" limit 1000) x), '[]'::jsonb)"
                ))
            }
            FieldType::One2many => {
                let Target::Model(t) = self.catalog.target(self.app, f)? else {
                    return None;
                };
                let inv = f.inverse.as_deref()?;
                let tt = qt(self.schema, &self.catalog.table(&t));
                Some(format!(
                    "coalesce((select jsonb_agg(x.\"id\") from (select \"id\" from {tt} where {} = r.\"id\" and \"archived_at\" is null order by \"id\" limit 1000) x), '[]'::jsonb)",
                    q(inv)
                ))
            }
            _ => None,
        }
    }

    /// `jsonb` expression building the record from alias `r`: system columns, then the named
    /// user fields (stored columns and relation lists).
    pub fn record_expr(&self, fields: &[&str]) -> String {
        let mut pairs: Vec<String> = vec![];
        for c in SYSTEM_COLUMNS {
            let ty = sotun_model::system_column_type(c).unwrap_or(FieldType::String);
            pairs.push(format!("'{c}', {}", json_of(&format!("r.{}", q(c)), ty)));
        }
        for key in fields {
            let Some(f) = self.model.fields.get(*key) else {
                continue;
            };
            if f.is_virtual_computed() {
                continue;
            }
            if f.is_stored() {
                pairs.push(format!(
                    "'{key}', {}",
                    json_of(&format!("r.{}", q(key)), f.ty)
                ));
            } else if let Some(e) = self.relation_expr(key, f) {
                pairs.push(format!("'{key}', {e}"));
            }
        }
        let chunks: Vec<String> = pairs
            .chunks(40)
            .map(|c| format!("jsonb_build_object({})", c.join(", ")))
            .collect();
        chunks.join(" || ")
    }
}

/// One entry of a resolved sort order.
#[derive(Debug, Clone)]
pub struct SortKey {
    pub name: String,
    pub desc: bool,
    pub ty: FieldType,
}

impl SortKey {
    pub fn order_sql(&self) -> String {
        format!(
            "r.{} {} nulls last",
            q(&self.name),
            if self.desc { "desc" } else { "asc" }
        )
    }
    pub fn value_expr(&self) -> String {
        json_of(&format!("r.{}", q(&self.name)), self.ty)
    }
}

/// Keyset condition "the row sorts after the cursor", null-aware (nulls sort last).
pub fn keyset(
    keys: &[SortKey],
    vals: &[Value],
    binds: &mut Vec<Typed>,
    model: &ModelDef,
) -> Result<String> {
    let bad =
        || Error::bad_request("cursor.invalid").detail("the cursor does not match this query");
    if keys.len() != vals.len() {
        return Err(bad());
    }
    let mut typed: Vec<Option<Typed>> = vec![];
    for (k, v) in keys.iter().zip(vals) {
        if v.is_null() {
            typed.push(None);
        } else {
            let def = column_info(model, &k.name).and_then(|x| x.1);
            typed.push(Some(filter_value(k.ty, def, v).map_err(|_| bad())?));
        }
    }
    let col = |k: &SortKey| format!("r.{}", q(&k.name));
    let mut ors: Vec<String> = vec![];
    for i in 0..keys.len() {
        let mut ands: Vec<String> = vec![];
        for j in 0..i {
            ands.push(match &typed[j] {
                None => format!("{} is null", col(&keys[j])),
                Some(t) => format!("{} = {}", col(&keys[j]), push(binds, t.clone())),
            });
        }
        match &typed[i] {
            None => continue,
            Some(t) => {
                let p = push(binds, t.clone());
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
        "false".into()
    } else {
        format!("({})", ors.join(" or "))
    })
}

/// Longest accepted full-text query (characters).
pub const FULLTEXT_MAX_QUERY: usize = 200;

/// The text-search vector of a record: the `fulltext` fields joined with spaces, `simple`
/// configuration (no stemming, no stop words, so every language tokenises the same). The index
/// and the query build this string with the same function: that is what lets the planner use it.
pub fn tsvector_expr(alias: &str, cols: &[&str]) -> String {
    let parts = cols
        .iter()
        .map(|c| {
            let col = if alias.is_empty() {
                q(c)
            } else {
                format!("{alias}.{}", q(c))
            };
            format!("coalesce({col}::text, '')")
        })
        .collect::<Vec<_>>()
        .join(" || ' ' || ");
    format!("to_tsvector('simple', {parts})")
}

/// The search condition on a vector expression: web-search syntax (words are ANDed, `"quoted
/// phrase"`, `or`, `-excluded`), never a syntax error whatever the user types.
pub fn tsquery_cond(vector: &str, binds: &mut Vec<Typed>, text: &str) -> String {
    let ph = push(binds, Typed::text(text, "text"));
    format!("{vector} @@ websearch_to_tsquery('simple', {ph})")
}

#[cfg(test)]
mod fulltext_tests {
    use super::*;

    #[test]
    fn vector_quotes_columns_and_is_the_same_for_index_and_query() {
        let v = tsvector_expr("", &["name", "note"]);
        assert_eq!(
            v,
            "to_tsvector('simple', coalesce(\"name\"::text, '') || ' ' || coalesce(\"note\"::text, ''))"
        );
        let aliased = tsvector_expr("t", &["name"]);
        assert!(aliased.contains("t.\"name\""), "{aliased}");
    }

    #[test]
    fn query_text_is_always_a_bind_never_inlined() {
        let mut binds = vec![];
        let c = tsquery_cond("v", &mut binds, "x'); drop table t; --");
        assert_eq!(binds.len(), 1);
        assert!(
            c.starts_with("v @@ websearch_to_tsquery('simple', $1"),
            "{c}"
        );
        assert!(!c.contains("drop table"));
    }
}
