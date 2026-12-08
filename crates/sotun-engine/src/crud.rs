//! Handlers of the generated capabilities: parse the input, compute the caller's access, call the
//! store, emit the event.

use std::sync::Arc;

use serde_json::{Map, Value, json};
use sotun_kernel::{Ctx, Event};
use sotun_model::{Filter, ModelDef};
use sotun_store::{Access, ModelRef, Page, Query, Record, StoreHandle};
use sotun_types::{Error, FieldError, Result};
use uuid::Uuid;

use crate::access::access_for;
use crate::common::user_of;
use crate::computed::{self, Plan};
use crate::hooks::{self, Env};

pub(crate) fn invalid(path: &str, code: &str, msg: impl Into<String>) -> Error {
    Error::validation(vec![FieldError::new(path, code, msg)])
}

pub(crate) fn object(input: &Value) -> Result<&Map<String, Value>> {
    static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
    match input {
        Value::Object(o) => Ok(o),
        Value::Null => Ok(EMPTY.get_or_init(Map::new)),
        _ => Err(invalid(
            "",
            "validation.type",
            "the input must be a JSON object",
        )),
    }
}

pub(crate) fn unknown_keys(o: &Map<String, Value>, allowed: &[&str]) -> Result<()> {
    let errs: Vec<FieldError> = o
        .keys()
        .filter(|k| !allowed.contains(&k.as_str()))
        .map(|k| {
            let hint = match sotun_model::util::suggest(k, allowed.iter().copied()) {
                Some(d) => format!("did you mean `{d}`?"),
                None => format!("allowed keys: {}", allowed.join(", ")),
            };
            FieldError::new(
                format!("/{k}"),
                "validation.unknown_key",
                format!("unknown input key `{k}`"),
            )
            .hint(hint)
        })
        .collect();
    if errs.is_empty() {
        Ok(())
    } else {
        Err(Error::validation(errs))
    }
}

pub(crate) fn id_of(o: &Map<String, Value>) -> Result<Uuid> {
    match o.get("id") {
        Some(Value::String(s)) => Uuid::parse_str(s)
            .map_err(|_| invalid("/id", "validation.format", "`id` must be a UUID")),
        _ => Err(invalid("/id", "validation.required", "`id` is required")),
    }
}

pub(crate) fn version_of(o: &Map<String, Value>) -> Result<i64> {
    match o.get("version").and_then(Value::as_i64) {
        Some(v) if v >= 1 => Ok(v),
        _ => Err(Error::validation(vec![
            FieldError::new(
                "/version",
                "validation.required",
                "`version` is required: the version number you read",
            )
            .hint("read the record first and send its `version` back"),
        ])),
    }
}

pub(crate) fn fields_of(o: &Map<String, Value>) -> Result<Record> {
    match o.get("fields") {
        Some(Value::Object(f)) => Ok(f.clone()),
        Some(_) => Err(invalid(
            "/fields",
            "validation.type",
            "`fields` must be an object of field values",
        )),
        None => Err(invalid(
            "/fields",
            "validation.required",
            "`fields` is required",
        )),
    }
}

pub(crate) fn string_list(v: &Value, path: &str) -> Result<Vec<String>> {
    let bad = || invalid(path, "validation.type", "expected a list of names");
    match v {
        Value::Array(a) => a
            .iter()
            .map(|x| x.as_str().map(String::from).ok_or_else(bad))
            .collect(),
        Value::String(s) => Ok(s
            .split(',')
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect()),
        _ => Err(bad()),
    }
}

pub(crate) fn query_of(o: &Map<String, Value>) -> Result<Query> {
    let mut q = Query::default();
    if let Some(f) = o.get("filter").filter(|f| !f.is_null()) {
        q.filter = Some(
            Filter::from_value(f).map_err(|e| Error::bad_request("query.bad_filter").detail(e))?,
        );
    }
    if let Some(s) = o.get("sort").filter(|s| !s.is_null()) {
        q.sort = string_list(s, "/sort")?;
    }
    if let Some(l) = o.get("limit").filter(|l| !l.is_null()) {
        let n = l.as_u64().filter(|n| *n >= 1).ok_or_else(|| {
            invalid(
                "/limit",
                "validation.range",
                "`limit` must be a positive integer",
            )
        })?;
        q.limit = Some(n.min(u32::MAX as u64) as u32);
    }
    if let Some(c) = o.get("cursor").filter(|c| !c.is_null()) {
        q.cursor = Some(
            c.as_str()
                .ok_or_else(|| invalid("/cursor", "validation.type", "`cursor` is a string"))?
                .to_string(),
        );
    }
    if let Some(b) = o.get("include_archived").filter(|b| !b.is_null()) {
        q.include_archived = b.as_bool().ok_or_else(|| {
            invalid(
                "/include_archived",
                "validation.type",
                "expected true or false",
            )
        })?;
    }
    if let Some(f) = o.get("fields").filter(|f| !f.is_null()) {
        q.fields = Some(string_list(f, "/fields")?);
    }
    Ok(q)
}

/// The `id` of a record the store returned.
pub(crate) fn id_in(rec: &Record) -> Option<Uuid> {
    rec.get("id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
}

pub(crate) fn emit(ctx: &Ctx, m: &ModelRef, verb: &str, rec: &Record) {
    let payload = json!({ "app": m.app, "model": m.model, "id": rec.get("id"), "version": rec.get("version") });
    let kind = format!("{}.{}.{verb}.v1", m.app, m.model);
    ctx.kernel()
        .emit(ctx, Event::new(kind, ctx.principal.tenant_id, payload));
}

/// Add the virtual computed fields to a record the store returned (all of them, masked by `read`).
pub(crate) fn finish(
    ctx: &Ctx,
    model: &ModelDef,
    plan: &Plan,
    a: &Access,
    mut rec: Record,
) -> Record {
    plan.apply(
        model,
        user_of(ctx).as_deref(),
        a.read.as_deref(),
        None,
        &mut rec,
    );
    rec
}

/// `list` with virtual computed fields.
pub(crate) async fn list_records(
    ctx: &Ctx,
    store: &StoreHandle,
    m: &ModelRef,
    model: &ModelDef,
    plan: &Plan,
    mut q: Query,
    a: &Access,
) -> Result<Page> {
    let w = plan.widen(a, q.fields.take());
    q.fields = w.fields.clone();
    let mut page = store.list(&ctx.principal, m, &q, a).await?;
    let user = user_of(ctx);
    for item in &mut page.items {
        plan.apply(
            model,
            user.as_deref(),
            a.read.as_deref(),
            w.needed.as_ref(),
            item,
        );
        computed::strip(item, &w.helpers);
    }
    Ok(page)
}

/// The input of a create after the engine added the stored computed fields, and the access that
/// lets the store write them.
pub(crate) fn stored_for_create(
    ctx: &Ctx,
    model: &ModelDef,
    plan: &Plan,
    fields: &Record,
    a: &Access,
) -> Result<(Record, Access)> {
    plan.reject_stored(fields)?;
    let mut ea = a.clone();
    let mut input = fields.clone();
    if !plan.stored.is_empty() {
        let mut base = plan.create_scratch(model, fields);
        plan.apply(model, user_of(ctx).as_deref(), None, None, &mut base);
        plan.eval_stored(
            model,
            &base,
            &mut input,
            user_of(ctx).as_deref(),
            &mut ea.engine_fields,
        )?;
    }
    Ok((input, ea))
}

/// The patch of an update after the engine added the stored computed fields (it reads the current
/// record when there are any), and the access that lets the store write them.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stored_for_update(
    ctx: &Ctx,
    store: &StoreHandle,
    m: &ModelRef,
    model: &ModelDef,
    plan: &Plan,
    id: Uuid,
    fields: &Record,
    a: &Access,
) -> Result<(Record, Access)> {
    plan.reject_stored(fields)?;
    let mut ea = a.clone();
    let mut patch = fields.clone();
    if !plan.stored.is_empty() {
        let mut base = computed::current(store, &ctx.principal, m, id, a).await?;
        for (k, v) in fields {
            base.insert(k.clone(), v.clone());
        }
        plan.apply(model, user_of(ctx).as_deref(), None, None, &mut base);
        plan.eval_stored(
            model,
            &base,
            &mut patch,
            user_of(ctx).as_deref(),
            &mut ea.engine_fields,
        )?;
    }
    Ok((patch, ea))
}

/// `create` with stored computed fields; emits `created`.
pub(crate) async fn create_record(
    ctx: &Ctx,
    store: &StoreHandle,
    m: &ModelRef,
    model: &ModelDef,
    plan: &Plan,
    fields: &Record,
    a: &Access,
) -> Result<Record> {
    let env = Env {
        ctx,
        store,
        m,
        model,
        a,
    };
    let mut extra: Vec<String> = Vec::new();
    let hooked;
    let fields = if hooks::wants_before(ctx, m, "create") {
        let mut patch = fields.clone();
        let mut seen = fields.clone();
        hooks::before(&env, "create", None, &mut seen, &mut patch, &mut extra).await?;
        hooked = patch;
        &hooked
    } else {
        fields
    };
    let (input, mut ea) = stored_for_create(ctx, model, plan, fields, a)?;
    ea.engine_fields.extend(extra);
    let rec = store.create(&ctx.principal, m, &input, &ea).await?;
    emit(ctx, m, "created", &rec);
    hooks::after(&env, "create", id_in(&rec), &rec).await;
    Ok(finish(ctx, model, plan, a, rec))
}

/// `update` with stored computed fields; emits `updated`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn update_record(
    ctx: &Ctx,
    store: &StoreHandle,
    m: &ModelRef,
    model: &ModelDef,
    plan: &Plan,
    id: Uuid,
    version: i64,
    fields: &Record,
    a: &Access,
) -> Result<Record> {
    let env = Env {
        ctx,
        store,
        m,
        model,
        a,
    };
    let mut extra: Vec<String> = Vec::new();
    let hooked;
    let fields = if hooks::wants_before(ctx, m, "update") {
        let mut seen = computed::current(store, &ctx.principal, m, id, a).await?;
        for (k, v) in fields {
            seen.insert(k.clone(), v.clone());
        }
        let mut patch = fields.clone();
        hooks::before(&env, "update", Some(id), &mut seen, &mut patch, &mut extra).await?;
        hooked = patch;
        &hooked
    } else {
        fields
    };
    let (patch, mut ea) = stored_for_update(ctx, store, m, model, plan, id, fields, a).await?;
    ea.engine_fields.extend(extra);
    let rec = store
        .update(&ctx.principal, m, id, version, &patch, &ea)
        .await?;
    emit(ctx, m, "updated", &rec);
    hooks::after(&env, "update", Some(id), &rec).await;
    Ok(finish(ctx, model, plan, a, rec))
}

/// Run the `before` hooks of `delete` or `restore` on the stored record (they cannot set fields).
async fn guard_stored(env: &Env<'_>, op: &str, id: Uuid) -> Result<()> {
    if !hooks::wants_before(env.ctx, env.m, op) {
        return Ok(());
    }
    let mut seen = computed::current(env.store, &env.ctx.principal, env.m, id, env.a).await?;
    hooks::before(
        env,
        op,
        Some(id),
        &mut seen,
        &mut Record::new(),
        &mut Vec::new(),
    )
    .await
}

pub async fn run(
    ctx: Ctx,
    m: ModelRef,
    model: Arc<ModelDef>,
    plan: Arc<Plan>,
    verb: &'static str,
    input: Value,
) -> Result<Value> {
    let store = ctx.resource::<StoreHandle>()?;
    let cap = format!("{}.{}.{verb}", m.app, m.model);
    let a: Access = access_for(&ctx, &cap, &model)?;
    let o = object(&input)?;
    let p = &ctx.principal;
    match verb {
        "list" => {
            unknown_keys(
                o,
                &[
                    "filter",
                    "sort",
                    "limit",
                    "cursor",
                    "include_archived",
                    "fields",
                ],
            )?;
            let page = list_records(&ctx, &store, &m, &model, &plan, query_of(o)?, &a).await?;
            Ok(json!({ "items": page.items, "next_cursor": page.next_cursor }))
        }
        "get" => {
            unknown_keys(o, &["id", "fields"])?;
            let rec = store.get(p, &m, id_of(o)?, &a).await?;
            Ok(Value::Object(finish(&ctx, &model, &plan, &a, rec)))
        }
        "create" => {
            unknown_keys(o, &["fields"])?;
            Ok(Value::Object(
                create_record(&ctx, &store, &m, &model, &plan, &fields_of(o)?, &a).await?,
            ))
        }
        "update" => {
            unknown_keys(o, &["id", "version", "fields"])?;
            Ok(Value::Object(
                update_record(
                    &ctx,
                    &store,
                    &m,
                    &model,
                    &plan,
                    id_of(o)?,
                    version_of(o)?,
                    &fields_of(o)?,
                    &a,
                )
                .await?,
            ))
        }
        "delete" => {
            unknown_keys(o, &["id", "version"])?;
            let id = id_of(o)?;
            let version = version_of(o)?;
            let env = Env {
                ctx: &ctx,
                store: &store,
                m: &m,
                model: &model,
                a: &a,
            };
            guard_stored(&env, "delete", id).await?;
            let rec = store.delete(p, &m, id, version, &a).await?;
            emit(&ctx, &m, "deleted", &rec);
            hooks::after(&env, "delete", Some(id), &rec).await;
            Ok(Value::Object(finish(&ctx, &model, &plan, &a, rec)))
        }
        _ => {
            unknown_keys(o, &["id"])?;
            let id = id_of(o)?;
            let env = Env {
                ctx: &ctx,
                store: &store,
                m: &m,
                model: &model,
                a: &a,
            };
            guard_stored(&env, "restore", id).await?;
            let rec = store.restore(p, &m, id, &a).await?;
            emit(&ctx, &m, "restored", &rec);
            hooks::after(&env, "restore", Some(id), &rec).await;
            Ok(Value::Object(finish(&ctx, &model, &plan, &a, rec)))
        }
    }
}
