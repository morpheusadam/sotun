//! Local-first sync (M8): pull the change log, push client operations, list conflicts.
//!
//! | id                   | kind    | tier  | what                                                      |
//! |----------------------|---------|-------|-----------------------------------------------------------|
//! | `sotun.sync.pull`    | query   | read  | changes after a cursor, with the records as the caller may read them |
//! | `sotun.sync.push`    | command | draft | a batch of client operations, idempotent by `op_id`, last writer wins per field |
//! | `sotun.sync.conflicts` | query | read  | the fields that lost, newest last                         |
//!
//! Pushed operations are replayed through the app's own capabilities (`a.m.create|update|delete|
//! restore`), so authorization, field masks, validation, hooks and events apply exactly as for any
//! other write. The only difference is the [`WriteStamp`] on the context: the store then records the
//! change with the client's clock and remembers the operation id in the same transaction.
//!
//! Rules (see `docs/sync.md`):
//! - Each field has a clock (the HLC of the write that set it). A pushed field is applied only when
//!   its HLC is newer than the stored clock; otherwise it lost and a conflict is stored.
//! - A delete beats a field update (the update conflicts with `record_deleted` or `record_archived`);
//!   a delete and a restore are ordered by their HLCs through the `_archived` clock.
//! - A `create` for an id that already exists is an update of that record.

use std::collections::HashMap;

use serde_json::{Map, Value, json};
use sotun_kernel::{CapabilityDescriptor, Ctx, Registrar, Tier, handler};
use sotun_mcp::AppCatalog;
use sotun_model::ModelDef;
use sotun_sync::pg as syncpg;
use sotun_sync::{
    ARCHIVED_FIELD, Change, ChangeOp, ConflictReason, DEFAULT_PULL_LIMIT, MAX_PULL_LIMIT,
    MAX_PUSH_OPS, OpResult, OpStatus, PullPage, PushOp, PushRequest, PushResponse, valid_op_id,
};
use sotun_types::{Error, FieldError, LostField, Result, WriteStamp, is_valid_key};
use sqlx::PgPool;
use uuid::Uuid;

use crate::access::access_for;

/// How often one operation is judged again after a concurrent write moved a clock or a version.
const MAX_ATTEMPTS: usize = 6;

pub fn register(r: &mut Registrar) {
    r.capability(
        CapabilityDescriptor::query(
            "sotun.sync.pull",
            "Pull the change log",
            json!({
                "type": "object",
                "properties": {
                    "since": { "type": "integer", "minimum": 0, "default": 0,
                        "description": "The `cursor` of the previous pull (0 for the first)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_PULL_LIMIT, "default": DEFAULT_PULL_LIMIT }
                },
                "additionalProperties": false
            }),
        )
        .describe(
            "Changes of the workspace after `since`, oldest first. Each carries the record as you may read it now and its per-field clocks. Pass the returned `cursor` next time; repeat while `has_more`.",
        ),
        handler(|ctx: Ctx, input: Value| async move { pull(ctx, input).await }),
    );
    r.capability(
        CapabilityDescriptor::command(
            "sotun.sync.push",
            "Push client operations",
            Tier::Draft,
            json!({
                "type": "object",
                "required": ["ops"],
                "properties": {
                    "ops": {
                        "type": "array", "minItems": 1, "maxItems": MAX_PUSH_OPS,
                        "items": {
                            "type": "object",
                            "required": ["op_id", "app", "model", "id", "op", "hlc"],
                            "properties": {
                                "op_id": { "type": "string", "maxLength": 128 },
                                "app": { "type": "string" },
                                "model": { "type": "string" },
                                "id": { "type": "string", "format": "uuid" },
                                "op": { "enum": ["create", "update", "delete", "restore"] },
                                "hlc": { "type": "string", "description": "`{wall:012x}-{counter:04x}-{node}`" },
                                "fields": { "type": "object" }
                            },
                            "additionalProperties": false
                        }
                    }
                },
                "additionalProperties": false
            }),
        )
        .describe(
            "Apply offline edits. Safe to repeat: an operation id seen before returns its earlier outcome. Per field the newest HLC wins; fields that lose are reported as conflicts and kept in the conflict list.",
        ),
        handler(|ctx: Ctx, input: Value| async move { push(ctx, input).await }),
    );
    r.capability(
        CapabilityDescriptor::query(
            "sotun.sync.conflicts",
            "List sync conflicts",
            json!({
                "type": "object",
                "properties": {
                    "after": { "type": "integer", "minimum": 0, "default": 0 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_PULL_LIMIT, "default": DEFAULT_PULL_LIMIT }
                },
                "additionalProperties": false
            }),
        )
        .describe(
            "Fields of pushed operations that did not win, with the value the client tried to write. Workspace admins see everyone's, others their own.",
        ),
        handler(|ctx: Ctx, input: Value| async move { conflicts(ctx, input).await }),
    );
}

// ---------------------------------------------------------------- input helpers

fn bad(pointer: &str, code: &str, msg: &str) -> Error {
    Error::validation(vec![FieldError::new(pointer, code, msg)])
}

fn int_in(o: &Map<String, Value>, key: &str, default: i64, min: i64, max: i64) -> Result<i64> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => match v.as_i64() {
            Some(n) if (min..=max).contains(&n) => Ok(n),
            _ => Err(bad(
                &format!("/{key}"),
                "validation.out_of_range",
                &format!("expected an integer from {min} to {max}"),
            )),
        },
    }
}

fn object_of(input: &Value, allowed: &[&str]) -> Result<Map<String, Value>> {
    let o = match input {
        Value::Object(o) => o.clone(),
        Value::Null => Map::new(),
        _ => return Err(Error::bad_request("validation.not_object")),
    };
    if let Some(k) = o.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(bad(
            &format!("/{k}"),
            "validation.unknown_field",
            "this field is not accepted",
        ));
    }
    Ok(o)
}

fn pool_of(ctx: &Ctx) -> Result<std::sync::Arc<PgPool>> {
    ctx.resource::<PgPool>()
}

// ---------------------------------------------------------------- pull

async fn pull(ctx: Ctx, input: Value) -> Result<Value> {
    let o = object_of(&input, &["since", "limit"])?;
    let since = int_in(&o, "since", 0, 0, i64::MAX)?;
    let limit = int_in(
        &o,
        "limit",
        i64::from(DEFAULT_PULL_LIMIT),
        1,
        i64::from(MAX_PULL_LIMIT),
    )?;
    let pool = pool_of(&ctx)?;

    let mut tx = sotun_db::begin(&pool, &ctx.principal).await?;
    let mut changes = syncpg::changes_since(&mut tx, since, limit + 1).await?;
    let (head, hlc) = syncpg::head(&mut tx).await?;
    let has_more = changes.len() as i64 > limit;
    changes.truncate(limit as usize);
    // Every group's ids, then every group's clocks, in the same transaction as the entries.
    let mut groups: Vec<((String, String), Vec<Uuid>)> = Vec::new();
    for c in &changes {
        let key = (c.app.clone(), c.model.clone());
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, ids)) => {
                if !ids.contains(&c.id) {
                    ids.push(c.id);
                }
            }
            None => groups.push((key, vec![c.id])),
        }
    }
    let mut clocks: HashMap<(String, String, Uuid), Map<String, Value>> = HashMap::new();
    for ((app, model), ids) in &groups {
        for (id, m) in syncpg::clocks_of(&mut tx, app, model, ids).await? {
            clocks.insert((app.clone(), model.clone(), id), m);
        }
    }
    tx.commit().await?;

    // The records go through `list`, so the caller's row scope and field masks decide what is seen.
    let mut records: HashMap<(String, String, Uuid), Value> = HashMap::new();
    let mut readable: HashMap<(String, String), bool> = HashMap::new();
    let mut deletes_visible: HashMap<(String, String), bool> = HashMap::new();
    for ((app, model), ids) in &groups {
        // Entries written while the model was still synced stay in the log; they are not served.
        if model_def(&ctx, app, model).is_some_and(|d| !d.sync) {
            readable.insert((app.clone(), model.clone()), false);
            continue;
        }
        let cap = format!("{app}.{model}.list");
        let q = json!({ "filter": { "id": { "in": ids } }, "include_archived": true, "limit": MAX_PULL_LIMIT });
        match ctx.kernel().execute(ctx.clone(), &cap, q).await {
            Ok(v) => {
                readable.insert((app.clone(), model.clone()), true);
                deletes_visible.insert(
                    (app.clone(), model.clone()),
                    sees_every_delete(&ctx, app, model),
                );
                for item in v
                    .get("items")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    if let Some(id) = item
                        .get("id")
                        .and_then(Value::as_str)
                        .and_then(|s| Uuid::try_parse(s).ok())
                    {
                        records.insert((app.clone(), model.clone(), id), item);
                    }
                }
            }
            // No access to the model (or it is gone): its entries are consumed but not shown.
            Err(e) if e.status == 403 || e.status == 404 => {
                readable.insert((app.clone(), model.clone()), false);
            }
            Err(e) => return Err(e),
        }
    }

    let cursor = changes.last().map_or(since, |c| c.seq);
    let mut out: Vec<Change> = Vec::with_capacity(changes.len());
    for mut c in changes {
        let key = (c.app.clone(), c.model.clone(), c.id);
        if !readable
            .get(&(c.app.clone(), c.model.clone()))
            .copied()
            .unwrap_or(false)
        {
            continue;
        }
        match records.get(&key) {
            Some(rec) => {
                let mut cl = Map::new();
                if let (Some(all), Some(obj)) = (clocks.get(&key), rec.as_object()) {
                    for (f, h) in all {
                        if f == ARCHIVED_FIELD || obj.contains_key(f) {
                            cl.insert(f.clone(), h.clone());
                        }
                    }
                }
                // The field list is the caller's view too: names the read mask hides stay hidden.
                if let Some(obj) = rec.as_object() {
                    c.fields.retain(|f| obj.contains_key(f));
                }
                c.record = Some(rec.clone());
                c.clocks = cl;
            }
            // Gone for good, or outside the caller's scope. Only a delete is worth telling, and
            // only to a caller who may read every record of the model: a row-scoped caller cannot
            // be told which gone record was in its scope, so it does not learn of foreign ones.
            None if c.op == ChangeOp::Delete
                && deletes_visible
                    .get(&(c.app.clone(), c.model.clone()))
                    .copied()
                    .unwrap_or(false) => {}
            None => continue,
        }
        out.push(c);
    }
    serde_json::to_value(PullPage {
        changes: out,
        cursor,
        head,
        has_more,
        hlc,
    })
    .map_err(|_| Error::internal())
}

/// May the caller hear of deletes of `app.model` records it can no longer read? Only when its read
/// access to the model has no row scope. A scoped caller would otherwise learn the ids and times of
/// deletes outside its scope (realtime withholds them the same way).
fn sees_every_delete(ctx: &Ctx, app: &str, model: &str) -> bool {
    let p = &ctx.principal;
    if p.operator || (p.tenant_id.is_some() && p.is_tenant_admin()) {
        return true;
    }
    let Some(def) = model_def(ctx, app, model) else {
        return false;
    };
    matches!(access_for(ctx, &format!("{app}.{model}.list"), &def), Ok(a) if a.scope.is_none())
}

fn model_def(ctx: &Ctx, app: &str, model: &str) -> Option<ModelDef> {
    let cat = ctx.resource::<AppCatalog>().ok()?;
    let def = cat.0.iter().find(|a| a.app == app)?.models.get(model)?;
    Some(def.clone())
}

// ---------------------------------------------------------------- push

async fn push(ctx: Ctx, input: Value) -> Result<Value> {
    let req: PushRequest = serde_json::from_value(input)
        .map_err(|e| Error::bad_request("sync.invalid_push").detail(e.to_string()))?;
    if req.ops.is_empty() || req.ops.len() > MAX_PUSH_OPS {
        return Err(bad(
            "/ops",
            "sync.ops_count",
            &format!("send 1 to {MAX_PUSH_OPS} operations per push"),
        ));
    }
    let pool = pool_of(&ctx)?;
    let mut results = Vec::with_capacity(req.ops.len());
    for op in req.ops {
        results.push(push_one(&ctx, &pool, op).await?);
    }
    let mut tx = sotun_db::begin(&pool, &ctx.principal).await?;
    let (head, hlc) = syncpg::head(&mut tx).await?;
    tx.commit().await?;
    serde_json::to_value(PushResponse { results, head, hlc }).map_err(|_| Error::internal())
}

fn rejected(op_id: &str, e: &Error) -> OpResult {
    OpResult {
        op_id: op_id.to_string(),
        status: OpStatus::Rejected,
        duplicate: false,
        seq: None,
        applied: vec![],
        conflicts: vec![],
        error: serde_json::to_value(e).ok(),
    }
}

fn from_known(op_id: &str, k: syncpg::KnownOp, duplicate: bool) -> OpResult {
    OpResult {
        op_id: op_id.to_string(),
        status: k.status,
        duplicate,
        seq: k.seq,
        applied: k.applied,
        conflicts: k.conflicts,
        error: None,
    }
}

async fn known(ctx: &Ctx, pool: &PgPool, op_id: &str) -> Result<Option<syncpg::KnownOp>> {
    let mut tx = sotun_db::begin(pool, &ctx.principal).await?;
    let k = syncpg::find_op(&mut tx, op_id).await?;
    tx.commit().await?;
    Ok(k)
}

fn retryable(e: &Error, op: ChangeOp) -> bool {
    (e.status == 409 && e.code == "sync.stale")
        || (e.status == 412 && e.code == "record.version_conflict")
        // two creates of one id raced: the loser becomes an update on the next round
        || (op == ChangeOp::Create && e.status == 409 && e.code == "conflict.duplicate")
}

async fn push_one(ctx: &Ctx, pool: &PgPool, op: PushOp) -> Result<OpResult> {
    if !valid_op_id(&op.op_id) {
        let e = bad(
            "/op_id",
            "sync.invalid_op_id",
            "1 to 128 printable characters, no spaces",
        );
        return Ok(rejected(&op.op_id, &e));
    }
    if let Err(e) = sotun_sync::Hlc::parse(&op.hlc) {
        let e = Error::bad_request("sync.invalid_hlc").detail(e.to_string());
        return Ok(rejected(&op.op_id, &e));
    }
    // `sotun` is the platform's own namespace (me, sync, ...): never a synced app.
    if op.app == "sotun" || !is_valid_key(&op.app) || !is_valid_key(&op.model) {
        let e = Error::not_found("sync.unknown_model");
        return Ok(rejected(&op.op_id, &e));
    }
    if let Some(k) = known(ctx, pool, &op.op_id).await? {
        return Ok(from_known(&op.op_id, k, true));
    }
    // Writes of a model without `sync: true` are not logged, so a push could not be replayed.
    if model_def(ctx, &op.app, &op.model).is_some_and(|d| !d.sync) {
        let e = Error::bad_request("sync.model_not_synced")
            .detail("the model does not declare `sync: true`");
        return Ok(rejected(&op.op_id, &e));
    }
    let mut last: Option<Error> = None;
    for _ in 0..MAX_ATTEMPTS {
        match judge_and_apply(ctx, pool, &op).await {
            Ok(r) => return Ok(r),
            Err(e) if retryable(&e, op.op) => last = Some(e),
            Err(e) => {
                // Another request may have won the race for this very operation id.
                if let Some(k) = known(ctx, pool, &op.op_id).await? {
                    return Ok(from_known(&op.op_id, k, true));
                }
                if e.status >= 500 {
                    return Err(e);
                }
                return Ok(rejected(&op.op_id, &e));
            }
        }
    }
    let e = last.unwrap_or_else(|| Error::conflict("sync.contended"));
    Ok(rejected(&op.op_id, &e))
}

/// One round: read the record and the clocks, decide per field, write what wins.
async fn judge_and_apply(ctx: &Ctx, pool: &PgPool, op: &PushOp) -> Result<OpResult> {
    let record = fetch(ctx, op).await?;
    let mut keys: Vec<String> = op.fields.keys().cloned().collect();
    keys.push(ARCHIVED_FIELD.to_string());
    let clocks = {
        let mut tx = sotun_db::begin(pool, &ctx.principal).await?;
        let c = syncpg::field_clocks(&mut tx, &op.app, &op.model, op.id, &keys).await?;
        tx.commit().await?;
        c
    };
    let archived_clock = clocks.get(ARCHIVED_FIELD).cloned();
    let archived = record
        .as_ref()
        .and_then(|r| r.get("archived_at"))
        .is_some_and(|v| !v.is_null());
    let newer_than_op =
        |clock: &Option<String>| clock.as_deref().is_some_and(|c| c >= op.hlc.as_str());

    // `create` of an existing record is an update of it.
    let verb = match (op.op, record.is_some()) {
        (ChangeOp::Create, true) => ChangeOp::Update,
        (v, _) => v,
    };

    // May the caller run this verb at all? Without it a caller who cannot write would still get
    // conflicts stored and their clock folded into the server's through the `supersede` paths.
    ctx.kernel()
        .check_access(ctx, &format!("{}.{}.{}", op.app, op.model, verb.as_str()))?;

    match verb {
        ChangeOp::Create => {
            if record.is_none() && newer_than_op(&archived_clock) {
                return superseded_all(
                    ctx,
                    pool,
                    op,
                    ConflictReason::RecordDeleted,
                    &archived_clock,
                )
                .await;
            }
            let stamp = WriteStamp {
                op_id: op.op_id.clone(),
                hlc: op.hlc.clone(),
                record_id: Some(op.id),
                guard: vec![],
                lost: vec![],
            };
            run(ctx, op, "create", json!({ "fields": op.fields }), stamp).await
        }
        ChangeOp::Update => {
            if op.fields.is_empty() {
                return Err(bad("/fields", "sync.no_fields", "an update needs fields"));
            }
            let Some(rec) = record else {
                if archived_clock.is_some() {
                    return superseded_all(
                        ctx,
                        pool,
                        op,
                        ConflictReason::RecordDeleted,
                        &archived_clock,
                    )
                    .await;
                }
                return Err(Error::not_found("record.not_found"));
            };
            if archived {
                return superseded_all(
                    ctx,
                    pool,
                    op,
                    ConflictReason::RecordArchived,
                    &archived_clock,
                )
                .await;
            }
            let mut kept = Map::new();
            let mut lost = Vec::new();
            for (f, v) in &op.fields {
                let stored = clocks.get(f);
                if stored.is_some_and(|s| s.as_str() >= op.hlc.as_str()) {
                    lost.push(LostField {
                        field: f.clone(),
                        reason: ConflictReason::LwwLost.as_str().to_string(),
                        winner_hlc: stored.cloned(),
                        value: Some(v.clone()),
                    });
                } else {
                    kept.insert(f.clone(), v.clone());
                }
            }
            if kept.is_empty() {
                return supersede(ctx, pool, op, lost).await;
            }
            let stamp = WriteStamp {
                op_id: op.op_id.clone(),
                hlc: op.hlc.clone(),
                record_id: None,
                guard: kept.keys().cloned().collect(),
                lost,
            };
            let input = json!({ "id": op.id, "version": rec.get("version").cloned().unwrap_or(Value::Null), "fields": kept });
            run(ctx, op, "update", input, stamp).await
        }
        ChangeOp::Delete => {
            let Some(rec) = record else {
                if archived_clock.is_some() {
                    return supersede(ctx, pool, op, vec![]).await;
                }
                return Err(Error::not_found("record.not_found"));
            };
            if archived {
                return supersede(ctx, pool, op, vec![]).await;
            }
            if newer_than_op(&archived_clock) {
                let lost = vec![LostField {
                    field: ARCHIVED_FIELD.to_string(),
                    reason: ConflictReason::LwwLost.as_str().to_string(),
                    winner_hlc: archived_clock,
                    value: None,
                }];
                return supersede(ctx, pool, op, lost).await;
            }
            let stamp = WriteStamp {
                op_id: op.op_id.clone(),
                hlc: op.hlc.clone(),
                record_id: None,
                guard: vec![ARCHIVED_FIELD.to_string()],
                lost: vec![],
            };
            let input = json!({ "id": op.id, "version": rec.get("version").cloned().unwrap_or(Value::Null) });
            run(ctx, op, "delete", input, stamp).await
        }
        ChangeOp::Restore => {
            let Some(_rec) = record else {
                if archived_clock.is_some() {
                    return superseded_all(
                        ctx,
                        pool,
                        op,
                        ConflictReason::RecordDeleted,
                        &archived_clock,
                    )
                    .await;
                }
                return Err(Error::not_found("record.not_found"));
            };
            if !archived {
                return supersede(ctx, pool, op, vec![]).await;
            }
            if newer_than_op(&archived_clock) {
                let lost = vec![LostField {
                    field: ARCHIVED_FIELD.to_string(),
                    reason: ConflictReason::LwwLost.as_str().to_string(),
                    winner_hlc: archived_clock,
                    value: None,
                }];
                return supersede(ctx, pool, op, lost).await;
            }
            let stamp = WriteStamp {
                op_id: op.op_id.clone(),
                hlc: op.hlc.clone(),
                record_id: None,
                guard: vec![ARCHIVED_FIELD.to_string()],
                lost: vec![],
            };
            run(ctx, op, "restore", json!({ "id": op.id }), stamp).await
        }
    }
}

/// The record as the caller may read it, `None` when it does not exist (or is not visible).
async fn fetch(ctx: &Ctx, op: &PushOp) -> Result<Option<Map<String, Value>>> {
    let cap = format!("{}.{}.get", op.app, op.model);
    match ctx
        .kernel()
        .execute(ctx.clone(), &cap, json!({ "id": op.id }))
        .await
    {
        Ok(Value::Object(o)) => Ok(Some(o)),
        Ok(_) => Ok(None),
        Err(e) if e.status == 404 && e.code != "kernel.unknown_capability" => Ok(None),
        Err(e) if e.code == "kernel.unknown_capability" => {
            Err(Error::not_found("sync.unknown_model"))
        }
        Err(e) => Err(e),
    }
}

/// Run the write through the app's capability with the stamp, then read back what was stored.
async fn run(
    ctx: &Ctx,
    op: &PushOp,
    verb: &str,
    input: Value,
    stamp: WriteStamp,
) -> Result<OpResult> {
    let cap = format!("{}.{}.{verb}", op.app, op.model);
    ctx.kernel()
        .execute(ctx.clone().with_stamp(Some(stamp)), &cap, input)
        .await?;
    let pool = pool_of(ctx)?;
    let k = known(ctx, &pool, &op.op_id)
        .await?
        .ok_or_else(|| Error::internal().detail("a stamped write left no operation record"))?;
    Ok(from_known(&op.op_id, k, false))
}

/// Nothing applies because of the record's state: every field conflicts for the same reason.
async fn superseded_all(
    ctx: &Ctx,
    pool: &PgPool,
    op: &PushOp,
    reason: ConflictReason,
    winner: &Option<String>,
) -> Result<OpResult> {
    let lost: Vec<LostField> = if op.fields.is_empty() {
        vec![LostField {
            field: ARCHIVED_FIELD.to_string(),
            reason: reason.as_str().to_string(),
            winner_hlc: winner.clone(),
            value: None,
        }]
    } else {
        op.fields
            .iter()
            .map(|(f, v)| LostField {
                field: f.clone(),
                reason: reason.as_str().to_string(),
                winner_hlc: winner.clone(),
                value: Some(v.clone()),
            })
            .collect()
    };
    supersede(ctx, pool, op, lost).await
}

/// Remember an operation that changed nothing and return its (superseded) outcome.
async fn supersede(
    ctx: &Ctx,
    pool: &PgPool,
    op: &PushOp,
    lost: Vec<LostField>,
) -> Result<OpResult> {
    let mut tx = sotun_db::begin(pool, &ctx.principal).await?;
    syncpg::record_superseded(
        &mut tx, &op.op_id, &op.app, &op.model, op.id, op.op, &op.hlc, &lost,
    )
    .await?;
    tx.commit().await?;
    let k = known(ctx, pool, &op.op_id)
        .await?
        .ok_or_else(|| Error::internal().detail("a superseded operation was not remembered"))?;
    Ok(from_known(&op.op_id, k, false))
}

// ---------------------------------------------------------------- conflicts

async fn conflicts(ctx: Ctx, input: Value) -> Result<Value> {
    let o = object_of(&input, &["after", "limit"])?;
    let after = int_in(&o, "after", 0, 0, i64::MAX)?;
    let limit = int_in(
        &o,
        "limit",
        i64::from(DEFAULT_PULL_LIMIT),
        1,
        i64::from(MAX_PULL_LIMIT),
    )?;
    let pool = pool_of(&ctx)?;
    let only = if ctx.principal.is_tenant_admin() {
        None
    } else {
        Some(ctx.principal.require_user()?)
    };
    let mut tx = sotun_db::begin(&pool, &ctx.principal).await?;
    let mut rows = syncpg::list_conflicts(&mut tx, after, limit + 1, only).await?;
    tx.commit().await?;
    let has_more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    let next_after = rows.last().map_or(after, |r| r.id);
    Ok(json!({ "items": rows, "next_after": next_after, "has_more": has_more }))
}
