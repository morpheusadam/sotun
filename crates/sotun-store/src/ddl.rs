//! The DDL planner: desired tables (from the definitions) against the live catalog of one tenant
//! schema, producing an ordered list of steps. Pure functions; `provision.rs` runs them.
//!
//! Managed objects (foreign keys, checks, unique indexes, indexes) are named
//! `sx_<kind>_<readable>_<hash>` where the hash covers the table and the logical definition, so
//! diffing is done purely by name: a changed definition is a new name (drop old, create new).
//! Data-losing steps (drop table, drop column, lossy type change) are `Destructive` and only run
//! when the caller opts in; everything else is `Safe`.

use std::collections::{BTreeMap, HashMap, HashSet};

use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value;
use sotun_model::util::{decimal_shape, is_date, is_datetime};
use sotun_model::{AppDef, FieldDef, FieldType, ModelDef};
use sotun_types::{Error, Result};

use crate::catalog::{Catalog, ModelRef, Target};
use crate::names::{join_table, obj_name, q, qt, sha_hex};
use crate::sql::{Compiler, Typed};

/// Bump when the shape of generated DDL changes (system columns, policy, naming).
pub const DDL_VERSION: &str = "1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Safe,
    Destructive,
    /// Information only, never executed.
    Notice,
}

#[derive(Debug, Clone, Serialize)]
pub struct Step {
    pub kind: StepKind,
    pub app: String,
    pub summary: String,
    pub sql: String,
    #[serde(skip)]
    pub stage: u8,
    #[serde(skip)]
    pub app_ord: usize,
    /// Table this step drops (kept in the manifest when the drop is skipped).
    #[serde(skip)]
    pub drops: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub schema: String,
    pub fingerprint: String,
    pub steps: Vec<Step>,
    /// Tables per app after this plan (recorded in `sotun_migrations`, used to find dropped tables).
    pub manifest: BTreeMap<String, Vec<String>>,
    /// Tables whose emptiness the plan wanted to know (probe, then plan again).
    #[serde(skip)]
    pub probes: Vec<String>,
}

impl Plan {
    /// True when nothing would be executed.
    pub fn is_empty(&self) -> bool {
        !self.steps.iter().any(|s| s.kind != StepKind::Notice)
    }
    pub fn has_destructive(&self) -> bool {
        self.steps.iter().any(|s| s.kind == StepKind::Destructive)
    }
    /// Human-readable SQL script.
    pub fn render(&self) -> String {
        let mut out = format!("-- schema {}\n", self.schema);
        if self.is_empty() && self.steps.is_empty() {
            out.push_str("-- up to date, nothing to do\n");
        }
        for s in &self.steps {
            let tag = match s.kind {
                StepKind::Safe => "safe",
                StepKind::Destructive => "DESTRUCTIVE",
                StepKind::Notice => "notice",
            };
            out.push_str(&format!("-- [{tag}] {}: {}\n", s.app, s.summary));
            if s.kind != StepKind::Notice {
                out.push_str(&s.sql);
                out.push_str(";\n");
            }
        }
        out
    }
}

// ----------------------------------------------------------------------------------- live state

#[derive(Debug, Clone)]
pub struct LiveCol {
    pub ty: String,
    pub not_null: bool,
    pub default: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct LiveTable {
    pub cols: IndexMap<String, LiveCol>,
    pub constraints: HashSet<String>,
    pub indexes: HashSet<String>,
    pub rls: bool,
    pub forced: bool,
    pub policy: bool,
    pub granted: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Live {
    pub tables: HashMap<String, LiveTable>,
}

// ----------------------------------------------------------------------------------- desired

#[derive(Debug, Clone)]
pub struct ColSpec {
    pub name: String,
    pub ty: String,
    pub not_null: bool,
    pub default: Option<String>,
    pub renamed_from: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Obj {
    pub name: String,
    pub sql: String,
    pub summary: String,
}

#[derive(Debug, Clone)]
pub struct TableSpec {
    pub app: String,
    pub app_ord: usize,
    pub name: String,
    pub renamed_from: Option<String>,
    pub cols: Vec<ColSpec>,
    pub pk: Vec<String>,
    pub constraints: Vec<Obj>,
    pub indexes: Vec<Obj>,
}

fn pg_ty(ty: FieldType, scale: Option<u8>) -> String {
    match ty.pg_type(scale).as_str() {
        "timestamptz" => "timestamp with time zone".to_string(),
        other => other.to_string(),
    }
}

fn sql_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// SQL default expression for a field default, `None` when there is none (or it is unusable).
pub fn default_sql(f: &FieldDef) -> Option<String> {
    let d = f.default.as_ref()?;
    if d.is_null() {
        return None;
    }
    match f.ty {
        FieldType::String
        | FieldType::Text
        | FieldType::Email
        | FieldType::Phone
        | FieldType::Url
        | FieldType::Enum => d.as_str().filter(|s| !s.contains('\0')).map(sql_str),
        FieldType::Int => d.as_i64().map(|n| n.to_string()),
        FieldType::Bool => d.as_bool().map(|b| b.to_string()),
        FieldType::Decimal | FieldType::Money => {
            let t = match d {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => return None,
            };
            decimal_shape(&t).map(|_| t.trim_start_matches('+').to_string())
        }
        FieldType::Date => match d.as_str() {
            Some("today") => Some("current_date".into()),
            Some(s) if is_date(s) => Some(sql_str(s)),
            _ => None,
        },
        FieldType::Datetime => match d.as_str() {
            Some("now") => Some("now()".into()),
            Some(s) if is_datetime(s) => Some(format!("{}::timestamptz", sql_str(s))),
            _ => None,
        },
        FieldType::Json => Some(format!("{}::jsonb", sql_str(&d.to_string()))),
        _ => None,
    }
}

fn system_cols() -> Vec<ColSpec> {
    let c = |name: &str, ty: &str, nn: bool, def: Option<&str>| ColSpec {
        name: name.into(),
        ty: ty.into(),
        not_null: nn,
        default: def.map(String::from),
        renamed_from: None,
    };
    vec![
        c("id", "uuid", true, None),
        c("tenant_id", "uuid", true, Some("sotun.tid()")),
        c(
            "created_at",
            "timestamp with time zone",
            true,
            Some("now()"),
        ),
        c("created_by", "uuid", false, Some("sotun.uid()")),
        c(
            "updated_at",
            "timestamp with time zone",
            true,
            Some("now()"),
        ),
        c("updated_by", "uuid", false, Some("sotun.uid()")),
        c("archived_at", "timestamp with time zone", false, None),
        c("version", "bigint", true, Some("1")),
    ]
}

fn dedupe_cols(sets: Vec<Vec<String>>) -> Vec<Vec<String>> {
    let mut seen: HashSet<Vec<String>> = HashSet::new();
    sets.into_iter()
        .filter(|s| seen.insert(s.clone()))
        .collect()
}

fn fk_obj(schema: &str, table: &str, col: &str, target: &str, on_delete: &str) -> Obj {
    let name = obj_name("f", table, col, &format!("{col}->{target}:{on_delete}"));
    Obj {
        sql: format!(
            "alter table {} add constraint {} foreign key ({}) references {} (\"id\") on delete {on_delete}",
            qt(schema, table),
            q(&name),
            q(col),
            qt(schema, target)
        ),
        summary: format!("foreign key {table}.{col} -> {target}"),
        name,
    }
}

fn index_obj(
    schema: &str,
    table: &str,
    cols: &[String],
    unique: bool,
    partial: bool,
    label: &str,
) -> Obj {
    let kind = if unique { "u" } else { "i" };
    let joined = cols.join(",");
    let name = obj_name(
        kind,
        table,
        if label.is_empty() { &joined } else { label },
        &format!("{joined}|{partial}"),
    );
    let list = cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ");
    Obj {
        sql: format!(
            "create {}index {} on {} ({list}){}",
            if unique { "unique " } else { "" },
            q(&name),
            qt(schema, table),
            if partial {
                " where \"archived_at\" is null"
            } else {
                ""
            }
        ),
        summary: format!(
            "{} index on {table} ({joined})",
            if unique { "unique" } else { "plain" }
        ),
        name,
    }
}

/// Desired tables of one model (its own table plus one join table per many2many field).
fn model_specs(
    catalog: &Catalog,
    schema: &str,
    app_ord: usize,
    app: &AppDef,
    key: &str,
    m: &ModelDef,
    out: &mut Vec<TableSpec>,
) -> Result<()> {
    let table = app.table_name(key);
    let mut cols = system_cols();
    for (fk, f) in m.stored_fields() {
        cols.push(ColSpec {
            name: fk.clone(),
            ty: pg_ty(
                f.ty,
                f.scale
                    .or(Some(f.effective_scale()))
                    .filter(|_| f.ty.is_numeric()),
            ),
            not_null: f.required,
            default: default_sql(f),
            renamed_from: f.renamed_from.clone(),
        });
    }
    let mut constraints: Vec<Obj> = vec![];
    let mut plain: Vec<Vec<String>> = vec![];
    let mut uniq: Vec<Vec<String>> = vec![];
    for (fk, f) in m.stored_fields() {
        if f.ty == FieldType::Ref
            && let Some(Target::Model(t)) = catalog.target(app, f)
        {
            constraints.push(fk_obj(
                schema,
                &table,
                fk,
                &catalog.table(&t),
                f.on_delete().sql(),
            ));
            plain.push(vec![fk.clone()]);
        }
        if f.unique {
            uniq.push(vec![fk.clone()]);
        }
        if f.index {
            plain.push(vec![fk.clone()]);
        }
    }
    uniq.extend(m.unique.iter().cloned());
    for ix in &m.indexes {
        if ix.unique {
            uniq.push(ix.fields.clone())
        } else {
            plain.push(ix.fields.clone())
        }
    }
    let mut indexes: Vec<Obj> = vec![];
    let uniq = dedupe_cols(uniq);
    for cols_u in &uniq {
        indexes.push(index_obj(schema, &table, cols_u, true, m.archive, ""));
    }
    for cols_p in dedupe_cols(plain) {
        if !uniq.contains(&cols_p) {
            indexes.push(index_obj(schema, &table, &cols_p, false, false, ""));
        }
    }
    if !m.fulltext.is_empty() {
        let cols: Vec<&str> = m.fulltext.iter().map(String::as_str).collect();
        let joined = cols.join(",");
        let name = obj_name("i", &table, "fts", &format!("fts|{joined}"));
        indexes.push(Obj {
            sql: format!(
                "create index {} on {} using gin ({})",
                q(&name),
                qt(schema, &table),
                crate::sql::tsvector_expr("", &cols)
            ),
            summary: format!("full-text index on {table} ({joined})"),
            name,
        });
    }
    for c in &m.constraints {
        let mut binds: Vec<Typed> = vec![];
        let expr = Compiler {
            model: m,
            literal: true,
            alias: "",
            allowed: None,
            binds: &mut binds,
        }
        .compile(&c.check)?;
        let name = obj_name("c", &table, &c.name, &format!("{}|{expr}", c.name));
        constraints.push(Obj {
            sql: format!(
                "alter table {} add constraint {} check ({expr})",
                qt(schema, &table),
                q(&name)
            ),
            summary: format!("check `{}` on {table}", c.name),
            name,
        });
    }
    out.push(TableSpec {
        app: app.app.clone(),
        app_ord,
        name: table.clone(),
        renamed_from: m.renamed_from.as_ref().map(|o| app.table_name(o)),
        cols,
        pk: vec!["id".into()],
        constraints,
        indexes,
    });
    for (fk, f) in &m.fields {
        if f.ty != FieldType::Many2many || f.compute.is_some() {
            continue;
        }
        let jt = join_table(&app.app, key, fk);
        let col = |name: &str, ty: &str, nn: bool, def: Option<&str>| ColSpec {
            name: name.into(),
            ty: ty.into(),
            not_null: nn,
            default: def.map(String::from),
            renamed_from: None,
        };
        let mut cs = vec![fk_obj(schema, &jt, "left_id", &table, "cascade")];
        if let Some(Target::Model(t)) = catalog.target(app, f) {
            cs.push(fk_obj(
                schema,
                &jt,
                "right_id",
                &catalog.table(&t),
                "cascade",
            ));
        }
        out.push(TableSpec {
            app: app.app.clone(),
            app_ord,
            name: jt.clone(),
            renamed_from: None,
            cols: vec![
                col("left_id", "uuid", true, None),
                col("right_id", "uuid", true, None),
                col("tenant_id", "uuid", true, Some("sotun.tid()")),
            ],
            pk: vec!["left_id".into(), "right_id".into()],
            constraints: cs,
            indexes: vec![index_obj(
                schema,
                &jt,
                &["right_id".to_string()],
                false,
                false,
                "",
            )],
        });
    }
    Ok(())
}

/// Desired tables of all apps, in dependency order.
pub fn specs(catalog: &Catalog, schema: &str) -> Result<Vec<TableSpec>> {
    let mut out = vec![];
    for (ord, app) in catalog.ordered().into_iter().enumerate() {
        for (key, m) in &app.models {
            model_specs(catalog, schema, ord, app, key, m, &mut out)?;
        }
    }
    Ok(out)
}

/// Hash of everything the planner would create: equal fingerprints mean "nothing to do".
pub fn fingerprint(specs: &[TableSpec]) -> String {
    let mut s = format!("v{DDL_VERSION}\n");
    for t in specs {
        s.push_str(&format!("T {} {:?}\n", t.name, t.renamed_from));
        for c in &t.cols {
            s.push_str(&format!(
                "C {} {} {} {:?} {:?}\n",
                c.name, c.ty, c.not_null, c.default, c.renamed_from
            ));
        }
        for o in t.constraints.iter().chain(&t.indexes) {
            s.push_str(&format!("O {}\n", o.name));
        }
    }
    sha_hex(&s)
}

// ----------------------------------------------------------------------------------- compare

fn norm_default(s: &str) -> String {
    let lower = s.to_lowercase();
    let head = lower.split("::").next().unwrap_or("");
    head.chars()
        .filter(|c| !matches!(c, '\'' | ' ' | '(' | ')'))
        .collect()
}

fn json_literal(s: &str) -> Option<Value> {
    let start = s.find('\'')?;
    let end = s.rfind('\'')?;
    if end <= start {
        return None;
    }
    serde_json::from_str(&s[start + 1..end].replace("''", "'")).ok()
}

fn digits14(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).take(14).collect()
}

fn default_eq(ty: &str, want: &Option<String>, live: &Option<String>) -> bool {
    match (want, live) {
        (None, None) => true,
        (Some(w), Some(l)) => {
            if ty == "jsonb" {
                return match (json_literal(w), json_literal(l)) {
                    (Some(a), Some(b)) => a == b,
                    _ => norm_default(w) == norm_default(l),
                };
            }
            if ty == "timestamp with time zone"
                && !w.contains("now()")
                && !l.contains("now()")
                && !l.to_lowercase().contains("current_")
            {
                return digits14(w) == digits14(l);
            }
            norm_default(w) == norm_default(l)
        }
        _ => false,
    }
}

fn parse_numeric(t: &str) -> Option<(i32, i32)> {
    let inner = t.strip_prefix("numeric(")?.strip_suffix(')')?;
    let (p, s) = inner.split_once(',')?;
    Some((p.trim().parse().ok()?, s.trim().parse().ok()?))
}

/// Type change that cannot lose data.
fn widening(old: &str, new: &str) -> bool {
    if new == "text" {
        return true;
    }
    if let (Some((op, os)), Some((np, ns))) = (parse_numeric(old), parse_numeric(new)) {
        return ns >= os && np - ns >= op - os;
    }
    if old == "bigint"
        && let Some((np, ns)) = parse_numeric(new)
    {
        return np - ns >= 19;
    }
    false
}

// ----------------------------------------------------------------------------------- planner

struct Out {
    steps: Vec<Step>,
}

impl Out {
    fn add(
        &mut self,
        kind: StepKind,
        stage: u8,
        t: &TableSpec,
        summary: impl Into<String>,
        sql: impl Into<String>,
    ) {
        self.steps.push(Step {
            kind,
            app: t.app.clone(),
            summary: summary.into(),
            sql: sql.into(),
            stage,
            app_ord: t.app_ord,
            drops: None,
        });
    }
}

fn col_def(c: &ColSpec, with_not_null: bool) -> String {
    let mut s = format!("{} {}", q(&c.name), c.ty);
    if let Some(d) = &c.default {
        s.push_str(&format!(" default {d}"));
    }
    if with_not_null && c.not_null {
        s.push_str(" not null");
    }
    s
}

fn create_table_sql(schema: &str, t: &TableSpec) -> String {
    let cols = t
        .cols
        .iter()
        .map(|c| col_def(c, true))
        .collect::<Vec<_>>()
        .join(", ");
    let pk = t.pk.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ");
    format!(
        "create table {} ({cols}, primary key ({pk}))",
        qt(schema, &t.name)
    )
}

fn rls_steps(out: &mut Out, schema: &str, t: &TableSpec, stage: u8, lt: Option<&LiveTable>) {
    let tbl = qt(schema, &t.name);
    if lt.is_none_or(|l| !l.rls) {
        out.add(
            StepKind::Safe,
            stage,
            t,
            format!("enable row level security on {}", t.name),
            format!("alter table {tbl} enable row level security"),
        );
    }
    if lt.is_none_or(|l| !l.forced) {
        out.add(
            StepKind::Safe,
            stage,
            t,
            format!("force row level security on {}", t.name),
            format!("alter table {tbl} force row level security"),
        );
    }
    if lt.is_none_or(|l| !l.policy) {
        out.add(
            StepKind::Safe,
            stage,
            t,
            format!("tenant isolation policy on {}", t.name),
            format!("create policy tenant_isolation on {tbl} using (tenant_id = sotun.tid()) with check (tenant_id = sotun.tid())"),
        );
    }
    if lt.is_none_or(|l| !l.granted) {
        out.add(
            StepKind::Safe,
            stage,
            t,
            format!("grant access on {} to the app role", t.name),
            format!("grant select, insert, update, delete on table {tbl} to sotun_app"),
        );
    }
}

/// Plan the schema of one tenant.
///
/// `manifests`: tables each app owned after its last migration (to detect dropped models).
/// `nonempty`: probe results; unknown tables are assumed non-empty (conservative) and listed in
/// `Plan::probes` so the caller can probe and plan again.
pub fn plan(
    schema: &str,
    specs: &[TableSpec],
    live: &Live,
    manifests: &HashMap<String, Vec<String>>,
    nonempty: &HashMap<String, bool>,
) -> Plan {
    let mut out = Out { steps: vec![] };
    let mut probes: Vec<String> = vec![];
    let desired: HashSet<&str> = specs.iter().map(|t| t.name.as_str()).collect();
    let mut renamed_old: HashSet<String> = HashSet::new();

    for t in specs {
        let existing: Option<String> = if live.tables.contains_key(&t.name) {
            Some(t.name.clone())
        } else {
            t.renamed_from
                .clone()
                .filter(|o| live.tables.contains_key(o) && !desired.contains(o.as_str()))
        };
        let want_names: HashSet<&str> = t
            .constraints
            .iter()
            .chain(&t.indexes)
            .map(|o| o.name.as_str())
            .collect();

        let Some(old_name) = existing else {
            out.add(
                StepKind::Safe,
                1,
                t,
                format!("create table {}", t.name),
                create_table_sql(schema, t),
            );
            rls_steps(&mut out, schema, t, 1, None);
            for o in t.constraints.iter().chain(&t.indexes) {
                out.add(StepKind::Safe, 2, t, o.summary.clone(), o.sql.clone());
            }
            continue;
        };
        let lt = &live.tables[&old_name];
        let cur = qt(schema, &old_name);

        // stage 0: stale managed objects go first (they may depend on columns about to change)
        let mut stale: Vec<&String> = lt
            .constraints
            .iter()
            .filter(|n| !want_names.contains(n.as_str()))
            .collect();
        stale.sort();
        for n in stale {
            out.add(
                StepKind::Safe,
                0,
                t,
                format!("drop constraint {n}"),
                format!("alter table {cur} drop constraint {}", q(n)),
            );
        }
        let mut stale_ix: Vec<&String> = lt
            .indexes
            .iter()
            .filter(|n| !want_names.contains(n.as_str()))
            .collect();
        stale_ix.sort();
        for n in stale_ix {
            out.add(
                StepKind::Safe,
                0,
                t,
                format!("drop index {n}"),
                format!("drop index {}", qt(schema, n)),
            );
        }

        if old_name != t.name {
            renamed_old.insert(old_name.clone());
            out.add(
                StepKind::Safe,
                1,
                t,
                format!("rename table {old_name} to {}", t.name),
                format!("alter table {cur} rename to {}", q(&t.name)),
            );
        }
        let tbl = qt(schema, &t.name);

        let want_cols: HashSet<&str> = t.cols.iter().map(|c| c.name.as_str()).collect();
        let mut matched: HashSet<String> = HashSet::new();
        let mut is_empty: Option<bool> = None;
        let mut empty = |probes: &mut Vec<String>| -> bool {
            if let Some(e) = is_empty {
                return e;
            }
            let e = match nonempty.get(&old_name) {
                Some(ne) => !*ne,
                None => {
                    probes.push(old_name.clone());
                    false
                }
            };
            is_empty = Some(e);
            e
        };

        for c in &t.cols {
            let mut live_name = c.name.clone();
            let mut lc = lt.cols.get(&c.name);
            if lc.is_none()
                && let Some(old) = &c.renamed_from
                && lt.cols.contains_key(old)
                && !want_cols.contains(old.as_str())
            {
                out.add(
                    StepKind::Safe,
                    1,
                    t,
                    format!("rename column {}.{old} to {}", t.name, c.name),
                    format!(
                        "alter table {tbl} rename column {} to {}",
                        q(old),
                        q(&c.name)
                    ),
                );
                lc = lt.cols.get(old);
                live_name = old.clone();
            }
            matched.insert(live_name);
            let Some(lc) = lc else {
                let nn = c.not_null && (c.default.is_some() || empty(&mut probes));
                out.add(
                    StepKind::Safe,
                    1,
                    t,
                    format!("add column {}.{}", t.name, c.name),
                    format!("alter table {tbl} add column {}", col_def(c, nn)),
                );
                if c.not_null && !nn {
                    out.add(
                        StepKind::Notice,
                        1,
                        t,
                        format!("column {}.{} is required but the table has rows and the field has no default: added as nullable", t.name, c.name),
                        String::new(),
                    );
                }
                continue;
            };
            if lc.ty != c.ty {
                let kind = if widening(&lc.ty, &c.ty) {
                    StepKind::Safe
                } else {
                    StepKind::Destructive
                };
                out.add(
                    kind,
                    1,
                    t,
                    format!(
                        "change type of {}.{} from {} to {}",
                        t.name, c.name, lc.ty, c.ty
                    ),
                    format!(
                        "alter table {tbl} alter column {} type {} using {}::{}",
                        q(&c.name),
                        c.ty,
                        q(&c.name),
                        c.ty
                    ),
                );
            }
            if !default_eq(&c.ty, &c.default, &lc.default) {
                match &c.default {
                    Some(d) => out.add(
                        StepKind::Safe,
                        1,
                        t,
                        format!("set default of {}.{}", t.name, c.name),
                        format!(
                            "alter table {tbl} alter column {} set default {d}",
                            q(&c.name)
                        ),
                    ),
                    None => out.add(
                        StepKind::Safe,
                        1,
                        t,
                        format!("drop default of {}.{}", t.name, c.name),
                        format!("alter table {tbl} alter column {} drop default", q(&c.name)),
                    ),
                }
            }
            if c.not_null && !lc.not_null {
                if let Some(d) = &c.default {
                    out.add(
                        StepKind::Safe,
                        1,
                        t,
                        format!("fill empty {}.{} with its default", t.name, c.name),
                        format!(
                            "update {tbl} set {} = {d} where {} is null",
                            q(&c.name),
                            q(&c.name)
                        ),
                    );
                    out.add(
                        StepKind::Safe,
                        1,
                        t,
                        format!("set not null on {}.{}", t.name, c.name),
                        format!("alter table {tbl} alter column {} set not null", q(&c.name)),
                    );
                } else if empty(&mut probes) {
                    out.add(
                        StepKind::Safe,
                        1,
                        t,
                        format!("set not null on {}.{}", t.name, c.name),
                        format!("alter table {tbl} alter column {} set not null", q(&c.name)),
                    );
                } else {
                    out.add(
                        StepKind::Notice,
                        1,
                        t,
                        format!(
                            "{}.{} is now required but has rows and no default: left nullable",
                            t.name, c.name
                        ),
                        String::new(),
                    );
                }
            } else if !c.not_null && lc.not_null {
                out.add(
                    StepKind::Safe,
                    1,
                    t,
                    format!("drop not null on {}.{}", t.name, c.name),
                    format!(
                        "alter table {tbl} alter column {} drop not null",
                        q(&c.name)
                    ),
                );
            }
        }
        for lname in lt.cols.keys() {
            if !matched.contains(lname) {
                out.add(
                    StepKind::Destructive,
                    1,
                    t,
                    format!("drop column {}.{lname}", t.name),
                    format!("alter table {tbl} drop column {}", q(lname)),
                );
            }
        }

        rls_steps(&mut out, schema, t, 2, Some(lt));
        for o in t.constraints.iter().chain(&t.indexes) {
            if !lt.constraints.contains(&o.name) && !lt.indexes.contains(&o.name) {
                out.add(StepKind::Safe, 2, t, o.summary.clone(), o.sql.clone());
            }
        }
    }

    // models that disappeared since the last migration of their app
    let mut dropped: Vec<(&String, &String)> = vec![];
    for (app, tables) in manifests {
        for tn in tables {
            if !desired.contains(tn.as_str())
                && live.tables.contains_key(tn)
                && !renamed_old.contains(tn)
            {
                dropped.push((app, tn));
            }
        }
    }
    dropped.sort();
    for (app, tn) in dropped {
        let ord = specs
            .iter()
            .find(|s| &s.app == app)
            .map_or(usize::MAX, |s| s.app_ord);
        out.steps.push(Step {
            kind: StepKind::Destructive,
            app: app.clone(),
            summary: format!("drop table {tn} (no longer defined)"),
            sql: format!("drop table {}", qt(schema, tn)),
            stage: 1,
            app_ord: ord,
            drops: Some(tn.clone()),
        });
    }

    out.steps.sort_by_key(|s| (s.stage, s.app_ord));
    let mut manifest: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for t in specs {
        manifest
            .entry(t.app.clone())
            .or_default()
            .push(t.name.clone());
    }
    probes.sort();
    probes.dedup();
    Plan {
        schema: schema.to_string(),
        fingerprint: fingerprint(specs),
        steps: out.steps,
        manifest,
        probes,
    }
}

/// The plan against an empty database: every table, constraint and index of the apps.
pub fn plan_fresh(catalog: &Catalog) -> Result<Plan> {
    let schema = crate::names::schema_name(uuid::Uuid::nil());
    let sp = specs(catalog, &schema)?;
    Ok(plan(
        &schema,
        &sp,
        &Live::default(),
        &HashMap::new(),
        &HashMap::new(),
    ))
}

/// Table name of a model (convenience for callers outside this module).
pub fn table_of(catalog: &Catalog, m: &ModelRef) -> Result<String> {
    catalog
        .model(m)
        .map(|(a, _)| a.table_name(&m.model))
        .map_err(|e: Error| e)
}
