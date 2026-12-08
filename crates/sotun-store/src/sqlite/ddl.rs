//! SQLite flavour of the schema planner: the same model definitions as the Postgres planner, but
//! one file, no schemas and no row-level security. Tables carry a `tenant_id` column; every
//! statement of the store filters on it (decision D-M8-sqlite-1).
//!
//! SQLite cannot alter a column or add a constraint in place, so a change to a type, a not-null
//! flag, a default, a foreign key or a check becomes a table rebuild (create the new table, copy
//! the rows, drop the old one, rename), run with foreign keys off inside one transaction.
//! Renames of tables and columns, and plain added columns, stay cheap `ALTER` statements.

use std::collections::{BTreeMap, HashMap, HashSet};

use indexmap::IndexMap;
use serde_json::Value;
use sotun_model::util::{decimal_shape, is_date, is_datetime};
use sotun_model::{AppDef, FieldDef, FieldType, ModelDef};
use sotun_types::{Error, Result};
use sqlx::{AssertSqlSafe, Row, SqliteConnection};

use super::filter::{Compiler, Val, fmt_dec, norm_instant};
use crate::catalog::{Catalog, Target};
use crate::ddl::fingerprint;
use crate::ddl::{ColSpec, Live, LiveCol, LiveTable, Obj, Plan, Step, StepKind, TableSpec};
use crate::names::{join_table, obj_name, q};

/// A plan plus the statements behind each of its steps (`Step::sql` is for display only).
pub struct Planned {
    pub plan: Plan,
    pub stmts: Vec<Vec<String>>,
}

fn sql_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Declared SQLite column type. The names pick the affinity (`text_*` is TEXT, `integer*` is
/// INTEGER) and tell a reader of the file what the column holds.
fn decl_ty(f: &FieldDef) -> String {
    match f.ty {
        FieldType::Int => "integer".into(),
        FieldType::Bool => "integer_bool".into(),
        FieldType::Ref => "text_uuid".into(),
        FieldType::Date => "text_date".into(),
        FieldType::Datetime => "text_datetime".into(),
        FieldType::Json | FieldType::File => "text_json".into(),
        FieldType::Decimal | FieldType::Money => format!("text_dec{}", f.effective_scale()),
        _ => "text".into(),
    }
}

/// SQL default of a field, `None` when there is none. Constants are literals; "today" and
/// "now" are expressions (in parentheses), which an `ADD COLUMN` cannot carry.
pub fn default_sqlite(f: &FieldDef) -> Option<String> {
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
        FieldType::Bool => d.as_bool().map(|b| i64::from(b).to_string()),
        FieldType::Decimal | FieldType::Money => {
            let t = match d {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => return None,
            };
            decimal_shape(&t)?;
            Some(sql_str(&fmt_dec(&t, f.effective_scale())))
        }
        FieldType::Date => match d.as_str() {
            Some("today") => Some("(date('now'))".into()),
            Some(s) if is_date(s) => Some(sql_str(s)),
            _ => None,
        },
        FieldType::Datetime => match d.as_str() {
            Some("now") => Some("(strftime('%Y-%m-%dT%H:%M:%S','now') || '.000000Z')".into()),
            Some(s) if is_datetime(s) => norm_instant(s).ok().map(|s| sql_str(&s)),
            _ => None,
        },
        FieldType::Json => Some(sql_str(&d.to_string())),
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
        c("id", "text_uuid", true, None),
        c("tenant_id", "text_uuid", true, None),
        c("created_at", "text_datetime", true, None),
        c("created_by", "text_uuid", false, None),
        c("updated_at", "text_datetime", true, None),
        c("updated_by", "text_uuid", false, None),
        c("archived_at", "text_datetime", false, None),
        c("version", "integer", true, Some("1")),
    ]
}

fn dedupe_cols(sets: Vec<Vec<String>>) -> Vec<Vec<String>> {
    let mut seen: HashSet<Vec<String>> = HashSet::new();
    sets.into_iter()
        .filter(|s| seen.insert(s.clone()))
        .collect()
}

fn fk_obj(table: &str, col: &str, target: &str, on_delete: &str) -> Obj {
    let name = obj_name("f", table, col, &format!("{col}->{target}:{on_delete}"));
    Obj {
        sql: format!(
            "constraint {} foreign key ({}) references {} (\"id\") on delete {on_delete}",
            q(&name),
            q(col),
            q(target)
        ),
        summary: format!("foreign key {table}.{col} -> {target}"),
        name,
    }
}

/// Every index starts with `tenant_id`: lookups and uniqueness are per tenant.
fn index_obj(table: &str, cols: &[String], unique: bool, partial: bool, tenant: bool) -> Obj {
    let kind = if unique { "u" } else { "i" };
    let joined = cols.join(",");
    let name = obj_name(
        kind,
        table,
        &joined,
        &format!("{joined}|{partial}|{tenant}"),
    );
    let list = tenant
        .then(|| q("tenant_id"))
        .into_iter()
        .chain(cols.iter().map(|c| q(c)))
        .collect::<Vec<_>>()
        .join(", ");
    Obj {
        sql: format!(
            "create {}index {} on {} ({list}){}",
            if unique { "unique " } else { "" },
            q(&name),
            q(table),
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

fn model_specs(
    catalog: &Catalog,
    app_ord: usize,
    app: &AppDef,
    key: &str,
    m: &ModelDef,
    out: &mut Vec<TableSpec>,
) -> Result<()> {
    let table = app.table_name(key);
    if table.starts_with("sotun_") || table.starts_with("__sx_") || table.starts_with("sqlite_") {
        return Err(
            Error::unprocessable("definition.reserved_table").detail(format!(
                "the table name `{table}` is reserved by the SQLite store"
            )),
        );
    }
    let mut cols = system_cols();
    for (fk, f) in m.stored_fields() {
        cols.push(ColSpec {
            name: fk.clone(),
            ty: decl_ty(f),
            not_null: f.required,
            default: default_sqlite(f),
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
            constraints.push(fk_obj(&table, fk, &catalog.table(&t), f.on_delete().sql()));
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
        indexes.push(index_obj(&table, cols_u, true, m.archive, true));
    }
    for cols_p in dedupe_cols(plain) {
        if !uniq.contains(&cols_p) {
            indexes.push(index_obj(&table, &cols_p, false, false, true));
        }
    }
    for c in &m.constraints {
        let mut binds: Vec<Val> = vec![];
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
            sql: format!("constraint {} check ({expr})", q(&name)),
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
        let col = |name: &str| ColSpec {
            name: name.into(),
            ty: "text_uuid".into(),
            not_null: true,
            default: None,
            renamed_from: None,
        };
        let mut cs = vec![fk_obj(&jt, "left_id", &table, "cascade")];
        if let Some(Target::Model(t)) = catalog.target(app, f) {
            cs.push(fk_obj(&jt, "right_id", &catalog.table(&t), "cascade"));
        }
        out.push(TableSpec {
            app: app.app.clone(),
            app_ord,
            name: jt.clone(),
            renamed_from: None,
            cols: vec![col("left_id"), col("right_id"), col("tenant_id")],
            pk: vec!["left_id".into(), "right_id".into()],
            constraints: cs,
            indexes: vec![index_obj(
                &jt,
                &["right_id".to_string()],
                false,
                false,
                false,
            )],
        });
    }
    Ok(())
}

pub fn specs(catalog: &Catalog) -> Result<Vec<TableSpec>> {
    let mut out = vec![];
    for (ord, app) in catalog.ordered().into_iter().enumerate() {
        for (key, m) in &app.models {
            model_specs(catalog, ord, app, key, m, &mut out)?;
        }
    }
    Ok(out)
}

fn col_def(c: &ColSpec) -> String {
    let mut s = format!("{} {}", q(&c.name), c.ty);
    if c.ty.starts_with("text_dec") {
        s.push_str(" collate sx_dec");
    }
    if c.not_null {
        s.push_str(" not null");
    }
    if let Some(d) = &c.default {
        s.push_str(&format!(" default {d}"));
    }
    s
}

fn create_sql(name: &str, t: &TableSpec) -> String {
    let mut parts: Vec<String> = t.cols.iter().map(col_def).collect();
    parts.push(format!(
        "primary key ({})",
        t.pk.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ")
    ));
    parts.extend(t.constraints.iter().map(|o| o.sql.clone()));
    format!("create table {} (\n  {}\n)", q(name), parts.join(",\n  "))
}

// ----------------------------------------------------------------------------------- live state

/// Names of `constraint "sx_..."` clauses in a stored CREATE TABLE statement.
fn constraint_names(sql: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut rest = sql;
    while let Some(i) = rest.find("constraint \"sx_") {
        let tail = &rest[i + "constraint \"".len()..];
        match tail.find('"') {
            Some(j) => {
                out.insert(tail[..j].to_string());
                rest = &tail[j..];
            }
            None => break,
        }
    }
    out
}

async fn read_live(conn: &mut SqliteConnection) -> sqlx::Result<Live> {
    let mut live = Live::default();
    let tables = sqlx::query(
        "select name, sql from sqlite_master where type = 'table' \
         and name not like 'sqlite\\_%' escape '\\' and name not like 'sotun\\_%' escape '\\'",
    )
    .fetch_all(&mut *conn)
    .await?;
    for t in tables {
        let name: String = t.try_get_unchecked(0)?;
        let sql: Option<String> = t.try_get_unchecked(1)?;
        let info = sqlx::query(AssertSqlSafe(format!("pragma table_info({})", q(&name))))
            .fetch_all(&mut *conn)
            .await?;
        let mut cols: IndexMap<String, LiveCol> = IndexMap::new();
        for c in info {
            let cname: String = c.try_get_unchecked(1)?;
            let ty: Option<String> = c.try_get_unchecked(2)?;
            let nn: i64 = c.try_get_unchecked(3)?;
            let def: Option<String> = c.try_get_unchecked(4)?;
            cols.insert(
                cname,
                LiveCol {
                    ty: ty.unwrap_or_default(),
                    not_null: nn != 0,
                    default: def,
                },
            );
        }
        live.tables.insert(
            name,
            LiveTable {
                cols,
                constraints: constraint_names(&sql.unwrap_or_default()),
                ..LiveTable::default()
            },
        );
    }
    let idx = sqlx::query(
        "select name, tbl_name from sqlite_master where type = 'index' \
         and name like 'sx\\_%' escape '\\'",
    )
    .fetch_all(&mut *conn)
    .await?;
    for i in idx {
        let name: String = i.try_get_unchecked(0)?;
        let tbl: String = i.try_get_unchecked(1)?;
        if let Some(t) = live.tables.get_mut(&tbl) {
            t.indexes.insert(name);
        }
    }
    Ok(live)
}

fn norm_default(s: &Option<String>) -> Option<String> {
    let s = s.as_ref()?.trim();
    let s = s
        .strip_prefix('(')
        .and_then(|r| r.strip_suffix(')'))
        .unwrap_or(s);
    Some(s.trim().to_string())
}

/// Storage family of a declared type: a change inside a family keeps the data meaning.
fn family(ty: &str) -> &str {
    if ty.starts_with("text_dec") {
        "dec"
    } else {
        ty
    }
}

fn dec_scale(ty: &str) -> Option<u32> {
    ty.strip_prefix("text_dec").and_then(|s| s.parse().ok())
}

/// A column change that can lose or reinterpret data.
fn lossy(old: &str, new: &str) -> bool {
    let (o, n) = (old.to_ascii_lowercase(), new.to_ascii_lowercase());
    if o == n {
        return false;
    }
    if family(&o) != family(&n) {
        return true;
    }
    matches!((dec_scale(&o), dec_scale(&n)), (Some(a), Some(b)) if b < a)
}

fn addable(c: &ColSpec) -> bool {
    match &c.default {
        Some(d) => !d.starts_with('('),
        None => !c.not_null,
    }
}

fn join_stmts(stmts: &[String]) -> String {
    stmts.join(";\n")
}

/// Compare the desired tables with the file and produce the steps to get there.
pub async fn plan(conn: &mut SqliteConnection, catalog: &Catalog) -> Result<Planned> {
    let specs = specs(catalog)?;
    let fp = fingerprint(&specs);
    let live = read_live(conn).await?;
    let stored = sqlx::query("select app, summary from sotun_migrations")
        .fetch_all(&mut *conn)
        .await?;
    let mut old_manifest: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for r in &stored {
        let app: String = r.try_get_unchecked(0)?;
        let summary: String = r.try_get_unchecked(1)?;
        let tables: Vec<String> = serde_json::from_str(&summary).unwrap_or_default();
        old_manifest.insert(app, tables);
    }

    let mut manifest: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for app in catalog.ordered() {
        manifest.entry(app.app.clone()).or_default();
    }
    let desired_names: HashSet<&str> = specs.iter().map(|t| t.name.as_str()).collect();
    let mut steps: Vec<Step> = vec![];
    let mut stmts: Vec<Vec<String>> = vec![];
    let mut push = |kind: StepKind, t: &TableSpec, summary: String, ss: Vec<String>, drops| {
        steps.push(Step {
            kind,
            app: t.app.clone(),
            summary,
            sql: join_stmts(&ss),
            stage: 0,
            app_ord: t.app_ord,
            drops,
        });
        stmts.push(ss);
    };

    for t in &specs {
        manifest
            .entry(t.app.clone())
            .or_default()
            .push(t.name.clone());
        let old = if live.tables.contains_key(&t.name) {
            Some(t.name.clone())
        } else {
            t.renamed_from
                .clone()
                .filter(|o| live.tables.contains_key(o) && !desired_names.contains(o.as_str()))
        };
        let Some(old) = old else {
            let mut ss = vec![create_sql(&t.name, t)];
            ss.extend(t.indexes.iter().map(|o| o.sql.clone()));
            push(
                StepKind::Safe,
                t,
                format!("create table {}", t.name),
                ss,
                None,
            );
            continue;
        };
        let lt = &live.tables[&old];
        let mut ss: Vec<String> = vec![];
        let mut notes: Vec<String> = vec![];
        if old != t.name {
            ss.push(format!("alter table {} rename to {}", q(&old), q(&t.name)));
            notes.push(format!("rename table {old} -> {}", t.name));
        }
        // column mapping: desired column -> live source column
        let mut src: Vec<Option<String>> = vec![];
        for c in &t.cols {
            let s = if lt.cols.contains_key(&c.name) {
                Some(c.name.clone())
            } else {
                c.renamed_from
                    .clone()
                    .filter(|r| lt.cols.contains_key(r) && !t.cols.iter().any(|x| &x.name == r))
            };
            src.push(s);
        }
        let used: HashSet<&str> = src.iter().flatten().map(String::as_str).collect();
        let dropped: Vec<&String> = lt
            .cols
            .keys()
            .filter(|k| !used.contains(k.as_str()))
            .collect();
        let want_cons: HashSet<&str> = t.constraints.iter().map(|o| o.name.as_str()).collect();
        let have_cons: HashSet<&str> = lt.constraints.iter().map(String::as_str).collect();
        let mut rebuild = !dropped.is_empty() || want_cons != have_cons;
        let mut destructive = !dropped.is_empty();
        for (c, s) in t.cols.iter().zip(&src) {
            match s {
                Some(s) => {
                    let lc = &lt.cols[s];
                    if !lc.ty.eq_ignore_ascii_case(&c.ty)
                        || lc.not_null != c.not_null
                        || norm_default(&lc.default) != norm_default(&c.default)
                    {
                        rebuild = true;
                        destructive |= lossy(&lc.ty, &c.ty);
                    }
                }
                None => rebuild |= !addable(c),
            }
        }
        if rebuild {
            let tmp = format!("__sx_new_{}", t.name);
            ss.push(create_sql(&tmp, t));
            let mut into: Vec<String> = vec![];
            let mut from: Vec<String> = vec![];
            for (c, s) in t.cols.iter().zip(&src) {
                let Some(s) = s else { continue };
                into.push(q(&c.name));
                let was_null = !lt.cols[s].not_null;
                from.push(match (&c.default, c.not_null && was_null) {
                    (Some(d), true) => format!("coalesce({}, {d})", q(s)),
                    _ => q(s),
                });
            }
            ss.push(format!(
                "insert into {} ({}) select {} from {}",
                q(&tmp),
                into.join(", "),
                from.join(", "),
                q(&t.name)
            ));
            ss.push(format!("drop table {}", q(&t.name)));
            ss.push(format!("alter table {} rename to {}", q(&tmp), q(&t.name)));
            ss.extend(t.indexes.iter().map(|o| o.sql.clone()));
            notes.push(format!(
                "rebuild table {}{}",
                t.name,
                if dropped.is_empty() {
                    String::new()
                } else {
                    format!(
                        " (drops {})",
                        dropped
                            .iter()
                            .map(|d| d.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            ));
        } else {
            for (c, s) in t.cols.iter().zip(&src) {
                match s {
                    Some(s) if s != &c.name => {
                        ss.push(format!(
                            "alter table {} rename column {} to {}",
                            q(&t.name),
                            q(s),
                            q(&c.name)
                        ));
                        notes.push(format!("rename column {s} -> {}", c.name));
                    }
                    None => {
                        ss.push(format!(
                            "alter table {} add column {}",
                            q(&t.name),
                            col_def(c)
                        ));
                        notes.push(format!("add column {}", c.name));
                    }
                    _ => {}
                }
            }
            let want: HashSet<&str> = t.indexes.iter().map(|o| o.name.as_str()).collect();
            let mut gone: Vec<&String> = lt
                .indexes
                .iter()
                .filter(|n| !want.contains(n.as_str()))
                .collect();
            gone.sort();
            for n in gone {
                ss.push(format!("drop index {}", q(n)));
                notes.push(format!("drop index {n}"));
            }
            for o in &t.indexes {
                if !lt.indexes.contains(&o.name) {
                    ss.push(o.sql.clone());
                    notes.push(o.summary.clone());
                }
            }
        }
        if ss.is_empty() {
            continue;
        }
        let kind = if destructive {
            StepKind::Destructive
        } else {
            StepKind::Safe
        };
        push(kind, t, notes.join("; "), ss, None);
    }

    // tables an earlier plan created and the definitions no longer have
    let mut gone: Vec<(String, String)> = vec![];
    for (app, tables) in &old_manifest {
        for name in tables {
            if !desired_names.contains(name.as_str())
                && live.tables.contains_key(name)
                && !specs
                    .iter()
                    .any(|t| t.renamed_from.as_deref() == Some(name.as_str()))
            {
                gone.push((app.clone(), name.clone()));
            }
        }
    }
    for (app, name) in gone {
        steps.push(Step {
            kind: StepKind::Destructive,
            app: app.clone(),
            summary: format!("drop table {name}"),
            sql: format!("drop table {}", q(&name)),
            stage: 1,
            app_ord: usize::MAX,
            drops: Some(name.clone()),
        });
        stmts.push(vec![format!("drop table {}", q(&name))]);
    }
    Ok(Planned {
        plan: Plan {
            schema: "main".into(),
            fingerprint: fp,
            steps,
            manifest,
            probes: vec![],
        },
        stmts,
    })
}

async fn exec(conn: &mut SqliteConnection, sql: &str) -> sqlx::Result<()> {
    sqlx::query(AssertSqlSafe(sql.to_string()))
        .execute(&mut *conn)
        .await
        .map(|_| ())
}

fn failed(step: &Step, e: &sqlx::Error) -> Error {
    tracing::error!(step = %step.summary, error = %e, "sqlite migration step failed");
    Error::conflict("migration.failed").detail(format!(
        "the step `{}` failed; the file was left unchanged (the existing rows may break a new rule)",
        step.summary
    ))
}

/// Run a plan in one transaction with foreign keys off (rebuilds need that), then check them.
/// Returns how many steps were applied.
pub async fn run(
    conn: &mut SqliteConnection,
    catalog: &Catalog,
    p: &Planned,
    allow_destructive: bool,
) -> Result<usize> {
    exec(conn, "pragma foreign_keys = off").await?;
    let began = exec(conn, "begin immediate").await;
    let res = match began {
        Ok(()) => run_inner(conn, catalog, p, allow_destructive).await,
        Err(e) => Err(e.into()),
    };
    let fin = match &res {
        Ok(_) => exec(conn, "commit").await,
        Err(_) => exec(conn, "rollback").await,
    };
    let _ = exec(conn, "pragma foreign_keys = on").await;
    let n = res?;
    fin?;
    Ok(n)
}

async fn run_inner(
    conn: &mut SqliteConnection,
    catalog: &Catalog,
    p: &Planned,
    allow_destructive: bool,
) -> Result<usize> {
    let mut applied = 0;
    let mut skipped: Vec<&Step> = vec![];
    for (step, ss) in p.plan.steps.iter().zip(&p.stmts) {
        if step.kind == StepKind::Notice {
            continue;
        }
        if step.kind == StepKind::Destructive && !allow_destructive {
            skipped.push(step);
            continue;
        }
        for s in ss {
            exec(conn, s).await.map_err(|e| failed(step, &e))?;
        }
        applied += 1;
    }
    let broken = sqlx::query("pragma foreign_key_check")
        .fetch_all(&mut *conn)
        .await?;
    if !broken.is_empty() {
        return Err(Error::conflict("migration.failed")
            .detail("the migration would leave rows that point at missing records"));
    }
    // record what exists now; a skipped drop keeps its table in the manifest
    let mut manifest = p.plan.manifest.clone();
    for s in &skipped {
        if let Some(t) = &s.drops {
            manifest.entry(s.app.clone()).or_default().push(t.clone());
        }
    }
    let fp = if skipped.is_empty() {
        p.plan.fingerprint.as_str()
    } else {
        ""
    };
    exec(conn, "delete from sotun_migrations").await?;
    for (app, tables) in &manifest {
        let version = catalog
            .app(app)
            .map(|a| a.version.to_string())
            .unwrap_or_default();
        sqlx::query(
            "insert into sotun_migrations (app, fingerprint, version, summary) values (?1, ?2, ?3, ?4)",
        )
        .bind(app)
        .bind(fp)
        .bind(version)
        .bind(serde_json::to_string(tables).unwrap_or_else(|_| "[]".into()))
        .execute(&mut *conn)
        .await?;
    }
    Ok(applied)
}

/// True when the stored fingerprint equals the current one for every app: nothing to plan.
pub async fn up_to_date(conn: &mut SqliteConnection, catalog: &Catalog) -> Result<bool> {
    let specs = specs(catalog)?;
    let fp = fingerprint(&specs);
    let rows = sqlx::query("select app, fingerprint from sotun_migrations")
        .fetch_all(&mut *conn)
        .await?;
    let have: HashMap<String, String> = rows
        .iter()
        .filter_map(|r| {
            Some((
                r.try_get_unchecked::<String, _>(0).ok()?,
                r.try_get_unchecked::<String, _>(1).ok()?,
            ))
        })
        .collect();
    let apps: Vec<&AppDef> = catalog.ordered();
    Ok(have.len() == apps.len()
        && apps
            .iter()
            .all(|a| have.get(&a.app).is_some_and(|f| f == &fp)))
}
