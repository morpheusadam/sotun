//! Integrity that spans two models, enforced inside the write's own transaction.
//!
//! * `parent:` (child models): the parent row is locked `FOR UPDATE`, must be live and meet
//!   `editable_when`; the parent field is immutable; `inherit` fields follow the parent.
//! * `rollup:` (parent fields): recalculated from the live child rows after every child write.
//! * `ref_where:` (ref fields): the target must be live and match the condition.
//!
//! Nothing here trusts the caller: the checks read the database rows under lock, so concurrent
//! writes cannot slip past them (a line cannot be added to an entry that is being posted).
use std::collections::HashSet;

use serde_json::{Map, Value};
use sotun_db::Tx;
use sotun_model::{FieldType, ParentDef, RollupDef};
use sotun_types::{Error, FieldError, Result};
use sqlx::{AssertSqlSafe, Row};
use uuid::Uuid;

use super::{PgStore, uid};
use crate::Record;
use crate::catalog::{Catalog, ModelRef, Target};
use crate::coerce::field_value;
use crate::names::q;
use crate::sql::{Compiler, Shape, Typed, apply, push};

fn fe(path: impl Into<String>, code: &str, msg: impl Into<String>) -> FieldError {
    FieldError::new(path.into(), code, msg.into())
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

/// The parent definition of the shape's model and the parent model it points at.
fn parent_link<'a>(store: &PgStore, shape: &Shape<'a>) -> Option<(&'a ParentDef, ModelRef)> {
    let pd = shape.model.parent.as_ref()?;
    let f = shape.model.fields.get(&pd.field)?;
    match store.catalog.target(shape.app, f)? {
        Target::Model(t) => Some((pd, t)),
        Target::User => None,
    }
}

async fn read_uuid(tx: &mut Tx, shape: &Shape<'_>, id: Uuid, col: &str) -> Result<Option<Uuid>> {
    let mut binds: Vec<Typed> = vec![];
    let idp = uid(&mut binds, id);
    let sql = format!(
        "select r.{}::text as v from {} r where r.\"id\" = {idp}",
        q(col),
        shape.table()
    );
    let row = apply(sqlx::query(AssertSqlSafe(sql)), &binds)
        .fetch_optional(tx.conn())
        .await?;
    Ok(row
        .and_then(|r| r.try_get::<Option<String>, _>("v").ok().flatten())
        .and_then(|s| Uuid::try_parse(&s).ok()))
}

/// The locked parent: the values the child inherits (decimals as exact strings) and the child
/// keys whose given value equals the parent's (compared by Postgres, so `12.5` = `12.50`).
struct Locked {
    vals: Map<String, Value>,
    same: HashSet<String>,
}

/// Coerce the given inherited values to their SQL form; a value that does not coerce is left
/// for `prepare` to report.
fn given(shape: &Shape<'_>, pd: &ParentDef, input: &Record) -> Vec<(String, Typed)> {
    let mut out = vec![];
    for ck in pd.inherit.keys() {
        let (Some(v), Some(f)) = (input.get(ck), shape.model.fields.get(ck)) else {
            continue;
        };
        let mut errs = vec![];
        if let Some(t) = field_value(ck, f, v, &mut errs) {
            out.push((ck.clone(), t));
        }
    }
    out
}

/// Lock the parent row; require it live and editable. Returns the values the child inherits.
async fn lock_parent(
    store: &PgStore,
    tx: &mut Tx,
    schema: &str,
    pd: &ParentDef,
    pm: &ModelRef,
    pid: Uuid,
    given: Vec<(String, Typed)>,
) -> Result<Locked> {
    let ps = store.shape(pm, schema)?;
    let mut binds: Vec<Typed> = vec![];
    let idp = uid(&mut binds, pid);
    let cond = match &pd.editable_when {
        Some(f) => Compiler {
            model: ps.model,
            literal: false,
            alias: "r",
            allowed: None,
            binds: &mut binds,
        }
        .compile(f)?,
        None => "true".to_string(),
    };
    let obj = if pd.inherit.is_empty() {
        "'{}'::jsonb".to_string()
    } else {
        format!(
            "jsonb_build_object({})",
            pd.inherit
                .iter()
                .map(|(ck, pk)| {
                    // numeric through jsonb would come back as a binary float: send the text
                    let exact = ps
                        .model
                        .fields
                        .get(pk)
                        .is_some_and(|f| matches!(f.ty, FieldType::Decimal | FieldType::Money));
                    let cast = if exact { "::text" } else { "" };
                    format!("'{}', r.{}{cast}", ck.replace('\'', "''"), q(pk))
                })
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let mut eqs = String::new();
    let mut keys = vec![];
    for (i, (ck, t)) in given.into_iter().enumerate() {
        let Some(pk) = pd.inherit.get(&ck) else {
            continue;
        };
        let ph = push(&mut binds, t);
        eqs.push_str(&format!(
            ", (r.{} is not distinct from {ph}) as \"eq{i}\"",
            q(pk)
        ));
        keys.push((i, ck));
    }
    let arch = if ps.model.archive {
        "r.\"archived_at\" is not null"
    } else {
        "false"
    };
    let sql = format!(
        "select {arch} as arch, coalesce(({cond}), false) as ok, {obj} as v{eqs} from {} r where r.\"id\" = {idp} for update of r",
        ps.table()
    );
    let row = apply(sqlx::query(AssertSqlSafe(sql)), &binds)
        .fetch_optional(tx.conn())
        .await?;
    let path = format!("/fields/{}", pd.field);
    let Some(row) = row else {
        return Err(Error::validation(vec![fe(
            path,
            "validation.ref_missing",
            "the record this one belongs to does not exist",
        )]));
    };
    if row.try_get::<bool, _>("arch")? {
        return Err(Error::validation(vec![fe(
            path,
            "validation.ref_archived",
            "the record this one belongs to is archived",
        )]));
    }
    if !row.try_get::<bool, _>("ok")? {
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
        if row.try_get::<bool, _>(format!("eq{i}").as_str())? {
            same.insert(ck);
        }
    }
    let vals = match row.try_get::<Value, _>("v")? {
        Value::Object(o) => o,
        _ => Map::new(),
    };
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

/// Create: lock the parent, fill the inherited fields (reject different values), check refs.
pub(super) async fn before_create(
    store: &PgStore,
    tx: &mut Tx,
    schema: &str,
    shape: &Shape<'_>,
    input: &mut Record,
    engine: &mut Vec<String>,
) -> Result<()> {
    if let Some((pd, pm)) = parent_link(store, shape)
        && let Some(pid) = input
            .get(&pd.field)
            .and_then(Value::as_str)
            .and_then(|s| Uuid::try_parse(s).ok())
    {
        let g = given(shape, pd, input);
        let coerced: HashSet<String> = g.iter().map(|(k, _)| k.clone()).collect();
        let locked = lock_parent(store, tx, schema, pd, &pm, pid, g).await?;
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
    check_refs(store, tx, schema, shape, input).await
}

/// Update: the parent field is immutable, the parent must be editable, inherited values must
/// match. Returns the inherited fields present in the patch (the engine may write them).
pub(super) async fn before_update(
    store: &PgStore,
    tx: &mut Tx,
    schema: &str,
    shape: &Shape<'_>,
    id: Uuid,
    patch: &Record,
) -> Result<Vec<String>> {
    let mut extra = vec![];
    if let Some((pd, pm)) = parent_link(store, shape) {
        if patch.contains_key(&pd.field) {
            return Err(immutable(pd));
        }
        if let Some(pid) = read_uuid(tx, shape, id, &pd.field).await? {
            let g = given(shape, pd, patch);
            let coerced: HashSet<String> = g.iter().map(|(k, _)| k.clone()).collect();
            let locked = lock_parent(store, tx, schema, pd, &pm, pid, g).await?;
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
    check_refs(store, tx, schema, shape, patch).await?;
    Ok(extra)
}

/// Delete and restore: the parent must be editable.
pub(super) async fn before_remove(
    store: &PgStore,
    tx: &mut Tx,
    schema: &str,
    shape: &Shape<'_>,
    id: Uuid,
) -> Result<()> {
    if let Some((pd, pm)) = parent_link(store, shape)
        && let Some(pid) = read_uuid(tx, shape, id, &pd.field).await?
    {
        lock_parent(store, tx, schema, pd, &pm, pid, vec![]).await?;
    }
    Ok(())
}

/// The message a rejected ref gets. One text for every cause (missing, archived, outside the
/// condition, another workspace's user), so a caller cannot tell which rows exist behind the scope
/// (SEC-9b).
fn ref_rejected(k: &str, f: &sotun_model::FieldDef) -> FieldError {
    let msg = f
        .ref_message
        .as_ref()
        .map(|m| m.get("en").to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("`{k}` points at a record that is not allowed here"));
    fe(format!("/fields/{k}"), "validation.ref_rejected", msg)
}

/// Written refs: a `sotun.user` ref (single or many2many) must be a member of the current
/// workspace (it has no foreign key, SEC-14), and a `ref_where` ref must point at a live record
/// that meets the condition. Every refusal is the same `validation.ref_rejected` (SEC-9b).
async fn check_refs(
    store: &PgStore,
    tx: &mut Tx,
    schema: &str,
    shape: &Shape<'_>,
    input: &Record,
) -> Result<()> {
    let mut errs = vec![];
    for (k, v) in input {
        let Some(f) = shape.model.fields.get(k) else {
            continue;
        };
        if f.ty == FieldType::Many2many {
            // every id in the list is held to the same rules as a single `ref`
            for id in v
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().and_then(|s| Uuid::try_parse(s).ok()))
            {
                if !ref_ok(store, tx, schema, shape, f, id).await? {
                    errs.push(ref_rejected(k, f));
                    break; // one error per field, never which id
                }
            }
            continue;
        }
        let Some(id) = v.as_str().and_then(|s| Uuid::try_parse(s).ok()) else {
            continue; // null or malformed: the coercion reports it
        };
        if !ref_ok(store, tx, schema, shape, f, id).await? {
            errs.push(ref_rejected(k, f));
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(Error::validation(errs))
    }
}

/// May this id be stored in the reference field `f`? A user must be a member of the workspace;
/// a record must be live and satisfy the field's `ref_where`. Nothing else is checked here.
async fn ref_ok(
    store: &PgStore,
    tx: &mut Tx,
    schema: &str,
    shape: &Shape<'_>,
    f: &sotun_model::FieldDef,
    id: Uuid,
) -> Result<bool> {
    match store.catalog.target(shape.app, f) {
        Some(Target::User) if matches!(f.ty, FieldType::Ref | FieldType::Many2many) => {
            Ok(sqlx::query_scalar(
                "select exists (select 1 from sotun.memberships m \
                 where m.user_id = $1 and m.tenant_id = sotun.tid())",
            )
            .bind(id)
            .fetch_one(tx.conn())
            .await?)
        }
        Some(Target::Model(tm)) => {
            let Some(w) = &f.ref_where else {
                return Ok(true);
            };
            let ts = store.shape(&tm, schema)?;
            let mut binds: Vec<Typed> = vec![];
            let idp = uid(&mut binds, id);
            let cond = Compiler {
                model: ts.model,
                literal: false,
                alias: "r",
                allowed: None,
                binds: &mut binds,
            }
            .compile(w)?;
            let live = if ts.model.archive {
                "r.\"archived_at\" is null"
            } else {
                "true"
            };
            let sql = format!(
                "select ({live}) as live, coalesce(({cond}), false) as ok from {} r where r.\"id\" = {idp}",
                ts.table()
            );
            let row = apply(sqlx::query(AssertSqlSafe(sql)), &binds)
                .fetch_optional(tx.conn())
                .await?;
            Ok(match row {
                Some(r) => r.try_get::<bool, _>("live")? && r.try_get::<bool, _>("ok")?,
                None => false,
            })
        }
        _ => Ok(true),
    }
}

/// The parent records whose roll-ups depend on this child row (read before and after a write).
pub(super) async fn rollup_parents(
    store: &PgStore,
    tx: &mut Tx,
    shape: &Shape<'_>,
    m: &ModelRef,
    id: Uuid,
) -> Result<Vec<(ModelRef, Uuid)>> {
    let src = rollups_from(&store.catalog, m);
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
        if let Some(pid) = read_uuid(tx, shape, id, via).await? {
            for (pm, _, r) in &src {
                if r.via == via && !out.contains(&(pm.clone(), pid)) {
                    out.push((pm.clone(), pid));
                }
            }
        }
    }
    Ok(out)
}

/// A row changed as a side effect of another write (roll-up, inherited field), with the fields
/// that changed: the caller logs it for sync like any other update (ARC-6).
pub(super) type Touched = Vec<(ModelRef, Uuid, Vec<String>)>;

/// Refresh the roll-ups of the given parents (once each). Returns the parents whose totals changed.
pub(super) async fn settle(
    store: &PgStore,
    tx: &mut Tx,
    schema: &str,
    child: &ModelRef,
    parents: Vec<(ModelRef, Uuid)>,
) -> Result<Touched> {
    let mut touched = vec![];
    let mut seen: HashSet<(ModelRef, Uuid)> = HashSet::new();
    for (pm, pid) in parents {
        if !seen.insert((pm.clone(), pid)) {
            continue;
        }
        if let Some(sql) = store.rollup_sql(schema, &pm, Some(&child.model), true, false)? {
            // Lock the parent first, in its own statement: under READ COMMITTED the update below
            // then takes a snapshot that already holds every child committed by a writer that
            // got the lock before us (otherwise two concurrent child writes lose one sum).
            let mut binds: Vec<Typed> = vec![];
            let idp = uid(&mut binds, pid);
            let lock = format!(
                "select 1 from {} r where r.\"id\" = {idp} for update of r",
                store.shape(&pm, schema)?.table()
            );
            apply(sqlx::query(AssertSqlSafe(lock)), &binds)
                .execute(tx.conn())
                .await?;
            let mut binds: Vec<Typed> = vec![];
            let idp = uid(&mut binds, pid);
            // the update only matches when a total really changed
            let sql = format!("{} returning r.\"id\"", sql.replace("$ID", &idp));
            let changed = apply(sqlx::query(AssertSqlSafe(sql)), &binds)
                .fetch_optional(tx.conn())
                .await?;
            if changed.is_some() {
                let names = rollups_from(&store.catalog, child)
                    .into_iter()
                    .filter(|(m, _, _)| *m == pm)
                    .map(|(_, f, _)| f)
                    .collect();
                touched.push((pm, pid, names));
            }
        }
    }
    Ok(touched)
}

/// After a parent write: copy changed inherited fields into its children.
pub(super) async fn propagate(
    store: &PgStore,
    tx: &mut Tx,
    schema: &str,
    parent: &ModelRef,
    pid: Uuid,
    changed: &[String],
) -> Result<Touched> {
    let mut touched = vec![];
    for (cref, pd) in children_of(store, parent) {
        let pairs: Vec<(&String, &String)> = pd
            .inherit
            .iter()
            .filter(|(_, pk)| changed.contains(pk))
            .collect();
        if pairs.is_empty() {
            continue;
        }
        let sql = store.inherit_sql(schema, parent, &cref, pd, &pairs, true, false)?;
        let mut binds: Vec<Typed> = vec![];
        let idp = uid(&mut binds, pid);
        let sql = format!("{} returning c.\"id\"", sql.replace("$ID", &idp));
        let rows = apply(sqlx::query(AssertSqlSafe(sql)), &binds)
            .fetch_all(tx.conn())
            .await?;
        let names: Vec<String> = pairs.iter().map(|(c, _)| (*c).clone()).collect();
        for r in rows {
            touched.push((cref.clone(), r.try_get::<Uuid, _>(0)?, names.clone()));
        }
    }
    Ok(touched)
}

/// The child models (same app) whose `parent:` points at `parent`.
fn children_of<'a>(store: &'a PgStore, parent: &ModelRef) -> Vec<(ModelRef, &'a ParentDef)> {
    let Some(app) = store.catalog.app(&parent.app) else {
        return vec![];
    };
    let mut out = vec![];
    for (ck, cm) in &app.models {
        let Some(pd) = &cm.parent else { continue };
        let Some(f) = cm.fields.get(&pd.field) else {
            continue;
        };
        if let Some(Target::Model(t)) = store.catalog.target(app, f)
            && t == *parent
        {
            out.push((ModelRef::new(&parent.app, ck), pd));
        }
    }
    out
}

impl PgStore {
    /// `update` that makes the roll-up fields of `parent` equal their aggregates. `only_child`
    /// limits it to roll-ups over that child model; `by_id` adds `and r.id = $ID` (the caller
    /// substitutes the placeholder); `system` skips the `updated_*` stamps (migration backfill,
    /// no signed-in user). `None` when the model has no matching roll-up.
    pub(super) fn rollup_sql(
        &self,
        schema: &str,
        parent: &ModelRef,
        only_child: Option<&str>,
        by_id: bool,
        system: bool,
    ) -> Result<Option<String>> {
        let ps = self.shape(parent, schema)?;
        let mut sets = vec![];
        let mut diffs = vec![];
        for (fk, f) in &ps.model.fields {
            let Some(r) = &f.rollup else { continue };
            if only_child.is_some_and(|c| c != r.from) {
                continue;
            }
            let cref = ModelRef::new(&parent.app, &r.from);
            let cs = self.shape(&cref, schema)?;
            let agg = match &r.sum {
                Some(s) => format!("sum(c.{})", q(s)),
                None => "count(*)".to_string(),
            };
            let live = if cs.model.archive {
                " and c.\"archived_at\" is null"
            } else {
                ""
            };
            let x = format!(
                "coalesce((select {agg} from {} c where c.{} = r.\"id\"{live}), 0)",
                cs.table(),
                q(&r.via)
            );
            sets.push(format!("{} = {x}", q(fk)));
            diffs.push(format!("r.{} is distinct from {x}", q(fk)));
        }
        if sets.is_empty() {
            return Ok(None);
        }
        let stamp = if system {
            ", \"version\" = r.\"version\" + 1".to_string()
        } else {
            ", \"version\" = r.\"version\" + 1, \"updated_at\" = now(), \"updated_by\" = sotun.uid()"
                .to_string()
        };
        let id = if by_id { " and r.\"id\" = $ID" } else { "" };
        Ok(Some(format!(
            "update {} as r set {}{stamp} where ({}){id}",
            ps.table(),
            sets.join(", "),
            diffs.join(" or ")
        )))
    }

    /// `update` that copies the inherited `pairs` (child field, parent field) from `parent`
    /// into the rows of `child` that differ. `by_id` limits it to the parent `$ID`; `system`
    /// skips the `updated_*` stamps.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn inherit_sql(
        &self,
        schema: &str,
        parent: &ModelRef,
        child: &ModelRef,
        pd: &ParentDef,
        pairs: &[(&String, &String)],
        by_id: bool,
        system: bool,
    ) -> Result<String> {
        let cs = self.shape(child, schema)?;
        let ps = self.shape(parent, schema)?;
        let sets = pairs
            .iter()
            .map(|(c, p)| format!("{} = p.{}", q(c), q(p)))
            .collect::<Vec<_>>()
            .join(", ");
        let diff = pairs
            .iter()
            .map(|(c, p)| format!("c.{} is distinct from p.{}", q(c), q(p)))
            .collect::<Vec<_>>()
            .join(" or ");
        let stamp = if system {
            ", \"version\" = c.\"version\" + 1"
        } else {
            ", \"version\" = c.\"version\" + 1, \"updated_at\" = now(), \"updated_by\" = sotun.uid()"
        };
        let id = if by_id { " and p.\"id\" = $ID" } else { "" };
        Ok(format!(
            "update {} as c set {sets}{stamp} from {} p where c.{} = p.\"id\"{id} and ({diff})",
            cs.table(),
            ps.table(),
            q(&pd.field)
        ))
    }

    /// Make every inherited field of the tenant equal its parent's value (after a migration).
    pub(super) fn inherit_backfill_sql(&self, schema: &str) -> Result<Vec<String>> {
        let mut out = vec![];
        for app in self.catalog.ordered() {
            for mk in app.models.keys() {
                let pref = ModelRef::new(&app.app, mk);
                for (cref, pd) in children_of(self, &pref) {
                    let pairs: Vec<(&String, &String)> = pd.inherit.iter().collect();
                    if !pairs.is_empty() {
                        out.push(self.inherit_sql(schema, &pref, &cref, pd, &pairs, false, true)?);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Bring every roll-up of the tenant in line with its child rows (after a migration).
    pub(super) fn rollup_backfill_sql(&self, schema: &str) -> Result<Vec<String>> {
        let mut out = vec![];
        for app in self.catalog.ordered() {
            for (mk, m) in &app.models {
                if m.fields.values().any(|f| f.rollup.is_some())
                    && let Some(sql) =
                        self.rollup_sql(schema, &ModelRef::new(&app.app, mk), None, false, true)?
                {
                    out.push(sql);
                }
            }
        }
        Ok(out)
    }
}
