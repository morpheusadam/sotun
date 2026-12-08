//! Integrity that spans two models, on SQLite: the port of `pg/link.rs` (D-M8-13, D-M8-INT-2).
//!
//! * `parent:` (child models): the parent row must be live and meet `editable_when`; the parent
//!   field is immutable; `inherit` fields follow the parent.
//! * `rollup:` (parent fields): recalculated from the live child rows after every child write.
//! * `ref_where:` (ref fields): the target must be live and match the condition.
//!
//! The rules and error codes are the Postgres ones. Two differences, both from the engine:
//! there is no `FOR UPDATE`, because the in-process write gate and `begin immediate` already
//! serialise every writer of the file, so the rows read here cannot change before the commit;
//! and roll-up totals are added up in Rust with exact decimals, never with SQLite's `sum()`,
//! which goes through a float for decimal text.
use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};
use sotun_model::{FieldDef, FieldType, ModelDef, ParentDef, RollupDef};
use sotun_types::{Error, FieldError, Result};
use sqlx::{AssertSqlSafe, Row, SqliteConnection};
use uuid::Uuid;

use super::aggregate::{fmt_mant, parse_dec, rescale};
use super::filter::{Compiler, Val, now_instant, to_val};
use super::{Db, decode_col, push, scale_of};
use crate::Record;
use crate::catalog::{Catalog, ModelRef, Target};
use crate::coerce::field_value;
use crate::names::q;

fn fe(path: impl Into<String>, code: &str, msg: impl Into<String>) -> FieldError {
    FieldError::new(path.into(), code, msg.into())
}

fn too_large() -> Error {
    Error::unprocessable("rollup.too_large")
        .detail("a roll-up total is too large to add up exactly")
}

/// True when any loaded model uses a parent link or a roll-up (the backfill has work to do).
fn linked(cat: &Catalog) -> bool {
    cat.ordered().iter().any(|app| {
        app.models.values().any(|m| {
            m.parent.as_ref().is_some_and(|p| !p.inherit.is_empty())
                || m.fields.values().any(|f| f.rollup.is_some())
        })
    })
}

/// A roll-up that a write to `child` must refresh: parent model, field, definition.
fn rollups_from(cat: &Catalog, child: &ModelRef) -> Vec<(ModelRef, String, RollupDef)> {
    let Some(app) = cat.app(&child.app) else {
        return vec![];
    };
    let mut out = vec![];
    for (pk, pm) in &app.models {
        for (fk, f) in &pm.fields {
            if let Some(r) = &f.rollup
                && r.from == child.model
            {
                out.push((ModelRef::new(&child.app, pk), fk.clone(), r.clone()));
            }
        }
    }
    out
}

/// The parent definition of `m` and the parent model it points at.
fn parent_link<'a>(cat: &'a Catalog, m: &ModelRef) -> Option<(&'a ParentDef, ModelRef)> {
    let (app, model) = cat.model(m).ok()?;
    let pd = model.parent.as_ref()?;
    let f = model.fields.get(&pd.field)?;
    match cat.target(app, f)? {
        Target::Model(t) => Some((pd, t)),
        Target::User => None,
    }
}

/// The child models (same app) whose `parent:` points at `parent`.
fn children_of<'a>(cat: &'a Catalog, parent: &ModelRef) -> Vec<(ModelRef, &'a ParentDef)> {
    let Some(app) = cat.app(&parent.app) else {
        return vec![];
    };
    let mut out = vec![];
    for (ck, cm) in &app.models {
        let Some(pd) = &cm.parent else { continue };
        let Some(f) = cm.fields.get(&pd.field) else {
            continue;
        };
        if let Some(Target::Model(t)) = cat.target(app, f)
            && t == *parent
        {
            out.push((ModelRef::new(&parent.app, ck), pd));
        }
    }
    out
}

async fn read_uuid(
    conn: &mut SqliteConnection,
    cat: &Catalog,
    tenant: &str,
    m: &ModelRef,
    id: Uuid,
    col: &str,
) -> Result<Option<Uuid>> {
    let sql = format!(
        "select r.{} from {} r where r.\"tenant_id\" = ?1 and r.\"id\" = ?2",
        q(col),
        q(&cat.table(m))
    );
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(tenant.to_string())
        .bind(id.to_string())
        .fetch_optional(&mut *conn)
        .await
        .db()?;
    Ok(row
        .and_then(|r| r.try_get_unchecked::<Option<String>, _>(0).ok().flatten())
        .and_then(|s| Uuid::try_parse(&s).ok()))
}

/// The parent: the values the child inherits (in their JSON form) and the child keys whose
/// given value equals the parent's (compared by SQLite with the column's collation, so `12.5`
/// equals `12.50` under `sx_dec`).
struct Locked {
    vals: Map<String, Value>,
    same: HashSet<String>,
}

/// Coerce the given inherited values to their stored form; a value that does not coerce is left
/// for `prepare` to report.
fn given(model: &ModelDef, pd: &ParentDef, input: &Record) -> Vec<(String, Val)> {
    let mut out = vec![];
    for ck in pd.inherit.keys() {
        let (Some(v), Some(f)) = (input.get(ck), model.fields.get(ck)) else {
            continue;
        };
        let mut errs = vec![];
        if let Some(t) = field_value(ck, f, v, &mut errs)
            && let Ok(v) = to_val(&t)
        {
            out.push((ck.clone(), v));
        }
    }
    out
}

/// Read the parent row; require it live and editable. Returns the values the child inherits.
#[allow(clippy::too_many_arguments)]
async fn lock_parent(
    conn: &mut SqliteConnection,
    cat: &Catalog,
    tenant: &str,
    pd: &ParentDef,
    pm: &ModelRef,
    pid: Uuid,
    given: Vec<(String, Val)>,
) -> Result<Locked> {
    let (_, pmodel) = cat.model(pm)?;
    let mut binds = vec![Val::Text(tenant.to_string()), Val::Text(pid.to_string())];
    let cond = match &pd.editable_when {
        Some(f) => Compiler {
            model: pmodel,
            literal: false,
            alias: "r",
            allowed: None,
            binds: &mut binds,
        }
        .compile(f)?,
        None => "1".to_string(),
    };
    let mut cols = String::new();
    for (i, pk) in pd.inherit.values().enumerate() {
        cols.push_str(&format!(", r.{} as \"v{i}\"", q(pk)));
    }
    let mut keys = vec![];
    for (i, (ck, v)) in given.into_iter().enumerate() {
        let Some(pk) = pd.inherit.get(&ck) else {
            continue;
        };
        let ph = push(&mut binds, v);
        cols.push_str(&format!(", (r.{} is {ph}) as \"eq{i}\"", q(pk)));
        keys.push((i, ck));
    }
    let arch = if pmodel.archive {
        "(r.\"archived_at\" is not null)"
    } else {
        "0"
    };
    let sql = format!(
        "select {arch} as arch, coalesce(({cond}), 0) as ok{cols} from {} r where r.\"tenant_id\" = ?1 and r.\"id\" = ?2",
        q(&cat.table(pm))
    );
    let row = bound!(sql, binds).fetch_optional(&mut *conn).await.db()?;
    let path = format!("/fields/{}", pd.field);
    let Some(row) = row else {
        return Err(Error::validation(vec![fe(
            path,
            "validation.ref_missing",
            "the record this one belongs to does not exist",
        )]));
    };
    let flag = |name: &str| -> Result<bool> {
        Ok(row
            .try_get_unchecked::<Option<i64>, _>(name)
            .db()?
            .unwrap_or(0)
            != 0)
    };
    if flag("arch")? {
        return Err(Error::validation(vec![fe(
            path,
            "validation.ref_archived",
            "the record this one belongs to is archived",
        )]));
    }
    if !flag("ok")? {
        let msg = pd
            .locked_message
            .as_ref()
            .map(|m| m.get("en").to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                "the record this one belongs to is not editable in its current state".to_string()
            });
        return Err(Error::conflict("parent.locked")
            .detail(msg.clone())
            .with_errors(vec![fe(path, "parent.locked", msg)]));
    }
    let mut same = HashSet::new();
    for (i, ck) in keys {
        if flag(&format!("eq{i}"))? {
            same.insert(ck);
        }
    }
    let mut vals = Map::new();
    for (i, (ck, pk)) in pd.inherit.iter().enumerate() {
        let Some(pf) = pmodel.fields.get(pk) else {
            continue;
        };
        let v = decode_col(&row, &format!("v{i}"), pf.ty, scale_of(pmodel, pk))?;
        vals.insert(ck.clone(), v);
    }
    Ok(Locked { vals, same })
}

fn immutable(pd: &ParentDef) -> Error {
    Error::validation(vec![
        fe(
            format!("/fields/{}", pd.field),
            "validation.immutable",
            format!(
                "`{}` cannot be changed after the record is created",
                pd.field
            ),
        )
        .hint("delete the record and create it under the other parent"),
    ])
}

fn not_inherited(ck: &str) -> FieldError {
    fe(
        format!("/fields/{ck}"),
        "validation.inherited",
        format!("`{ck}` must equal the value of the record it belongs to"),
    )
    .hint("leave it out; the parent's value is used")
}

/// Create: check the parent, fill the inherited fields (reject different values), check refs.
pub(super) async fn before_create(
    conn: &mut SqliteConnection,
    cat: &Catalog,
    tenant: &str,
    m: &ModelRef,
    input: &mut Record,
    engine: &mut Vec<String>,
) -> Result<()> {
    let (_, model) = cat.model(m)?;
    if let Some((pd, pm)) = parent_link(cat, m)
        && let Some(pid) = input
            .get(&pd.field)
            .and_then(Value::as_str)
            .and_then(|s| Uuid::try_parse(s).ok())
    {
        let g = given(model, pd, input);
        let coerced: HashSet<String> = g.iter().map(|(k, _)| k.clone()).collect();
        let locked = lock_parent(conn, cat, tenant, pd, &pm, pid, g).await?;
        let mut errs = vec![];
        for ck in pd.inherit.keys() {
            let want = locked.vals.get(ck).cloned().unwrap_or(Value::Null);
            match input.get(ck) {
                None | Some(Value::Null) => {}
                Some(_) if !coerced.contains(ck) => continue, // malformed: `prepare` reports it
                Some(_) if locked.same.contains(ck) => {}
                Some(_) => {
                    errs.push(not_inherited(ck));
                    continue;
                }
            }
            if !want.is_null() {
                input.insert(ck.clone(), want);
                engine.push(ck.clone());
            }
        }
        if !errs.is_empty() {
            return Err(Error::validation(errs));
        }
    }
    check_refs(conn, cat, tenant, m, input).await
}

/// Update: the parent field is immutable, the parent must be editable, inherited values must
/// match. Returns the inherited fields present in the patch (the engine may write them).
pub(super) async fn before_update(
    conn: &mut SqliteConnection,
    cat: &Catalog,
    tenant: &str,
    m: &ModelRef,
    id: Uuid,
    patch: &Record,
) -> Result<Vec<String>> {
    let (_, model) = cat.model(m)?;
    let mut extra = vec![];
    if let Some((pd, pm)) = parent_link(cat, m) {
        if patch.contains_key(&pd.field) {
            return Err(immutable(pd));
        }
        if let Some(pid) = read_uuid(conn, cat, tenant, m, id, &pd.field).await? {
            let g = given(model, pd, patch);
            let coerced: HashSet<String> = g.iter().map(|(k, _)| k.clone()).collect();
            let locked = lock_parent(conn, cat, tenant, pd, &pm, pid, g).await?;
            let mut errs = vec![];
            for ck in pd.inherit.keys() {
                if !patch.contains_key(ck) || !coerced.contains(ck) {
                    continue;
                }
                if locked.same.contains(ck) {
                    extra.push(ck.clone());
                } else {
                    errs.push(not_inherited(ck));
                }
            }
            if !errs.is_empty() {
                return Err(Error::validation(errs));
            }
        }
    }
    check_refs(conn, cat, tenant, m, patch).await?;
    Ok(extra)
}

/// Delete and restore: the parent must be editable.
pub(super) async fn before_remove(
    conn: &mut SqliteConnection,
    cat: &Catalog,
    tenant: &str,
    m: &ModelRef,
    id: Uuid,
) -> Result<()> {
    if let Some((pd, pm)) = parent_link(cat, m)
        && let Some(pid) = read_uuid(conn, cat, tenant, m, id, &pd.field).await?
    {
        lock_parent(conn, cat, tenant, pd, &pm, pid, vec![]).await?;
    }
    Ok(())
}

/// `ref_where`: every written ref must point at a live record that meets the condition.
async fn check_refs(
    conn: &mut SqliteConnection,
    cat: &Catalog,
    tenant: &str,
    m: &ModelRef,
    input: &Record,
) -> Result<()> {
    let (app, model) = cat.model(m)?;
    let mut errs = vec![];
    for (k, v) in input {
        let Some(f) = model.fields.get(k) else {
            continue;
        };
        let Some(w) = &f.ref_where else { continue };
        let Some(id) = v.as_str().and_then(|s| Uuid::try_parse(s).ok()) else {
            continue; // null or malformed: the coercion reports it
        };
        let Some(Target::Model(tm)) = cat.target(app, f) else {
            continue;
        };
        let (_, tmodel) = cat.model(&tm)?;
        let mut binds = vec![Val::Text(tenant.to_string()), Val::Text(id.to_string())];
        let cond = Compiler {
            model: tmodel,
            literal: false,
            alias: "r",
            allowed: None,
            binds: &mut binds,
        }
        .compile(w)?;
        let live = if tmodel.archive {
            "(r.\"archived_at\" is null)"
        } else {
            "1"
        };
        let sql = format!(
            "select {live} as live, coalesce(({cond}), 0) as ok from {} r where r.\"tenant_id\" = ?1 and r.\"id\" = ?2",
            q(&cat.table(&tm))
        );
        let row = bound!(sql, binds).fetch_optional(&mut *conn).await.db()?;
        let path = format!("/fields/{k}");
        let Some(row) = row else {
            errs.push(fe(
                path,
                "validation.ref_missing",
                format!("`{k}` points at a record that does not exist"),
            ));
            continue;
        };
        let live = row
            .try_get_unchecked::<Option<i64>, _>("live")
            .db()?
            .unwrap_or(0)
            != 0;
        let ok = row
            .try_get_unchecked::<Option<i64>, _>("ok")
            .db()?
            .unwrap_or(0)
            != 0;
        if !live || !ok {
            let msg = f
                .ref_message
                .as_ref()
                .map(|m| m.get("en").to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    format!("`{k}` points at a record that is archived or not allowed here")
                });
            errs.push(fe(path, "validation.ref_rejected", msg));
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(Error::validation(errs))
    }
}

/// The parent records whose roll-ups depend on this child row (read before and after a write).
pub(super) async fn rollup_parents(
    conn: &mut SqliteConnection,
    cat: &Catalog,
    tenant: &str,
    m: &ModelRef,
    id: Uuid,
) -> Result<Vec<(ModelRef, Uuid)>> {
    let src = rollups_from(cat, m);
    if src.is_empty() {
        return Ok(vec![]);
    }
    let mut vias: Vec<&str> = vec![];
    for (_, _, r) in &src {
        if !vias.contains(&r.via.as_str()) {
            vias.push(&r.via);
        }
    }
    let mut out = vec![];
    for via in vias {
        if let Some(pid) = read_uuid(conn, cat, tenant, m, id, via).await? {
            for (pm, _, r) in &src {
                if r.via == via && !out.contains(&(pm.clone(), pid)) {
                    out.push((pm.clone(), pid));
                }
            }
        }
    }
    Ok(out)
}

/// Refresh the roll-ups over `child` of the given parents (once each).
pub(super) async fn settle(
    conn: &mut SqliteConnection,
    cat: &Catalog,
    tenant: &str,
    who: &Val,
    child: &ModelRef,
    parents: Vec<(ModelRef, Uuid)>,
) -> Result<()> {
    let mut seen: HashSet<(ModelRef, Uuid)> = HashSet::new();
    for (pm, pid) in parents {
        if !seen.insert((pm.clone(), pid)) {
            continue;
        }
        refresh(
            conn,
            cat,
            &pm,
            Some(&child.model),
            Some((tenant, pid)),
            Some(who),
        )
        .await?;
    }
    Ok(())
}

/// Scale a roll-up total is kept at: 0 for an `int` field, the field's scale otherwise.
fn total_scale(f: &FieldDef) -> u32 {
    if f.ty == FieldType::Int {
        0
    } else {
        u32::from(f.effective_scale())
    }
}

/// Make the roll-up fields of `parent` equal their totals over the live child rows. `only_child`
/// limits it to roll-ups over that child model; `one` limits it to one parent record of one
/// tenant (otherwise every record of every tenant: the migration backfill); `who` stamps
/// `updated_at`/`updated_by` (absent: a system write, only the version moves). A parent row is
/// written, and its version bumped, only when a total changed.
async fn refresh(
    conn: &mut SqliteConnection,
    cat: &Catalog,
    parent: &ModelRef,
    only_child: Option<&str>,
    one: Option<(&str, Uuid)>,
    who: Option<&Val>,
) -> Result<()> {
    let (_, pmodel) = cat.model(parent)?;
    let rolls: Vec<(&String, &FieldDef, &RollupDef)> = pmodel
        .fields
        .iter()
        .filter_map(|(k, f)| f.rollup.as_ref().map(|r| (k, f, r)))
        .filter(|(_, _, r)| only_child.is_none_or(|c| c == r.from))
        .collect();
    if rolls.is_empty() {
        return Ok(());
    }
    // totals per roll-up field, keyed by (tenant, parent id)
    let mut totals: Vec<HashMap<(String, String), i128>> = vec![];
    for (_, f, r) in &rolls {
        let scale = total_scale(f);
        let cref = ModelRef::new(&parent.app, &r.from);
        let (_, cmodel) = cat.model(&cref)?;
        let mut binds = vec![];
        let mut wh = format!("c.{} is not null", q(&r.via));
        if cmodel.archive {
            wh.push_str(" and c.\"archived_at\" is null");
        }
        if let Some((t, pid)) = one {
            let tp = push(&mut binds, Val::Text(t.to_string()));
            let ip = push(&mut binds, Val::Text(pid.to_string()));
            wh.push_str(&format!(
                " and c.\"tenant_id\" = {tp} and c.{} = {ip}",
                q(&r.via)
            ));
        }
        let val = match &r.sum {
            Some(s) => format!("cast(c.{} as text)", q(s)),
            None => "null".to_string(),
        };
        let sql = format!(
            "select c.\"tenant_id\", c.{}, {val} from {} c where {wh}",
            q(&r.via),
            q(&cat.table(&cref))
        );
        let rows = bound!(sql, binds).fetch_all(&mut *conn).await.db()?;
        let one_unit = rescale(1, 0, scale).map_err(|_| too_large())?;
        let mut acc: HashMap<(String, String), i128> = HashMap::new();
        for row in rows {
            let t: String = row.try_get_unchecked(0).db()?;
            let p: String = row.try_get_unchecked(1).db()?;
            let add = match &r.sum {
                None => one_unit,
                Some(_) => match row.try_get_unchecked::<Option<String>, _>(2).db()? {
                    None => 0,
                    Some(s) => {
                        let (m, sc) = parse_dec(&s).map_err(|_| too_large())?;
                        rescale(m, sc, scale).map_err(|_| too_large())?
                    }
                },
            };
            let e = acc.entry((t, p)).or_insert(0);
            *e = e.checked_add(add).ok_or_else(too_large)?;
        }
        totals.push(acc);
    }
    let mut binds = vec![];
    let mut wh = "1".to_string();
    if let Some((t, pid)) = one {
        let tp = push(&mut binds, Val::Text(t.to_string()));
        let ip = push(&mut binds, Val::Text(pid.to_string()));
        wh = format!("r.\"tenant_id\" = {tp} and r.\"id\" = {ip}");
    }
    let cols: String = rolls
        .iter()
        .map(|(k, _, _)| format!(", cast(r.{} as text)", q(k)))
        .collect();
    let table = q(&cat.table(parent));
    let sql = format!("select r.\"tenant_id\", r.\"id\"{cols} from {table} r where {wh}");
    let rows = bound!(sql, binds).fetch_all(&mut *conn).await.db()?;
    for row in rows {
        let t: String = row.try_get_unchecked(0).db()?;
        let p: String = row.try_get_unchecked(1).db()?;
        let key = (t, p);
        let mut ub: Vec<Val> = vec![];
        let mut sets = vec![];
        for (i, (fk, f, _)) in rolls.iter().enumerate() {
            let scale = total_scale(f);
            let want = totals[i].get(&key).copied().unwrap_or(0);
            let have = row.try_get_unchecked::<Option<String>, _>(i + 2).db()?;
            let same = have
                .and_then(|s| parse_dec(&s).ok())
                .and_then(|(m, sc)| rescale(m, sc, scale).ok())
                .is_some_and(|m| m == want);
            if same {
                continue;
            }
            let v = if f.ty == FieldType::Int {
                Val::Int(i64::try_from(want).map_err(|_| too_large())?)
            } else {
                Val::Text(fmt_mant(want, scale))
            };
            let ph = push(&mut ub, v);
            sets.push(format!("{} = {ph}", q(fk)));
        }
        if sets.is_empty() {
            continue;
        }
        sets.push("\"version\" = \"version\" + 1".to_string());
        if let Some(w) = who {
            let now = push(&mut ub, Val::Text(now_instant()));
            let by = push(&mut ub, w.clone());
            sets.push(format!("\"updated_at\" = {now}, \"updated_by\" = {by}"));
        }
        let tp = push(&mut ub, Val::Text(key.0));
        let ip = push(&mut ub, Val::Text(key.1));
        let sql = format!(
            "update {table} set {} where \"tenant_id\" = {tp} and \"id\" = {ip}",
            sets.join(", ")
        );
        bound!(sql, ub).execute(&mut *conn).await.db()?;
    }
    Ok(())
}

/// `update` that copies the inherited `pairs` (child field, parent field) into the rows of
/// `child` that differ from their parent. `one` limits it to the children of one parent of one
/// tenant (`?1` tenant, `?2` parent id); `stamp` adds the `updated_*` stamps as `?3`, `?4`.
fn inherit_sql(
    cat: &Catalog,
    parent: &ModelRef,
    child: &ModelRef,
    pd: &ParentDef,
    pairs: &[(&String, &String)],
    one: bool,
    stamp: bool,
) -> String {
    let pt = q(&cat.table(parent));
    let fk = q(&pd.field);
    let from = |pk: &str| {
        format!(
            "(select p.{} from {pt} p where p.\"tenant_id\" = c.\"tenant_id\" and p.\"id\" = c.{fk})",
            q(pk)
        )
    };
    let sets = pairs
        .iter()
        .map(|(c, p)| format!("{} = {}", q(c), from(p)))
        .collect::<Vec<_>>()
        .join(", ");
    let diff = pairs
        .iter()
        .map(|(c, p)| format!("c.{} is not {}", q(c), from(p)))
        .collect::<Vec<_>>()
        .join(" or ");
    let stamps = if stamp {
        ", \"updated_at\" = ?3, \"updated_by\" = ?4"
    } else {
        ""
    };
    let scope = if one {
        format!("c.\"tenant_id\" = ?1 and c.{fk} = ?2")
    } else {
        format!("c.{fk} is not null")
    };
    format!(
        "update {} as c set {sets}, \"version\" = c.\"version\" + 1{stamps} where {scope} and ({diff})",
        q(&cat.table(child))
    )
}

/// After a parent write: copy changed inherited fields into its children.
pub(super) async fn propagate(
    conn: &mut SqliteConnection,
    cat: &Catalog,
    tenant: &str,
    who: &Val,
    parent: &ModelRef,
    pid: Uuid,
    changed: &[String],
) -> Result<()> {
    for (cref, pd) in children_of(cat, parent) {
        let pairs: Vec<(&String, &String)> = pd
            .inherit
            .iter()
            .filter(|(_, pk)| changed.contains(pk))
            .collect();
        if pairs.is_empty() {
            continue;
        }
        let sql = inherit_sql(cat, parent, &cref, pd, &pairs, true, true);
        let binds = [
            Val::Text(tenant.to_string()),
            Val::Text(pid.to_string()),
            Val::Text(now_instant()),
            who.clone(),
        ];
        bound!(sql, binds).execute(&mut *conn).await.db()?;
    }
    Ok(())
}

/// Bring every inherited field and every roll-up of the file in line with the definitions, for
/// all tenants, in one transaction. Runs on every migration (once per process), because a
/// definition-only change (a new `inherit` pair, a roll-up that now sums another field) needs no
/// DDL; rows already right are not written.
pub(super) async fn backfill(conn: &mut SqliteConnection, cat: &Catalog) -> Result<()> {
    if !linked(cat) {
        return Ok(());
    }
    sqlx::query("begin immediate")
        .execute(&mut *conn)
        .await
        .db()?;
    let res = backfill_inner(conn, cat).await;
    let fin = if res.is_ok() { "commit" } else { "rollback" };
    let done = sqlx::query(AssertSqlSafe(fin.to_string()))
        .execute(&mut *conn)
        .await
        .db();
    res?;
    done.map(|_| ())
}

async fn backfill_inner(conn: &mut SqliteConnection, cat: &Catalog) -> Result<()> {
    for app in cat.ordered() {
        for mk in app.models.keys() {
            let pref = ModelRef::new(&app.app, mk);
            for (cref, pd) in children_of(cat, &pref) {
                let pairs: Vec<(&String, &String)> = pd.inherit.iter().collect();
                if pairs.is_empty() {
                    continue;
                }
                let sql = inherit_sql(cat, &pref, &cref, pd, &pairs, false, false);
                sqlx::query(AssertSqlSafe(sql))
                    .execute(&mut *conn)
                    .await
                    .db()?;
            }
        }
    }
    for app in cat.ordered() {
        for (mk, m) in &app.models {
            if m.fields.values().any(|f| f.rollup.is_some()) {
                refresh(conn, cat, &ModelRef::new(&app.app, mk), None, None, None).await?;
            }
        }
    }
    Ok(())
}
