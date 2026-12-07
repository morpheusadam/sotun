//! Handlers of the generated capabilities: parse the input, compute the caller's access, call the
//! store, emit the event.

use std::sync::Arc;

use serde_json::{Map, Value, json};
use sotun_kernel::{Ctx, Event};
use sotun_model::{Filter, ModelDef};
use sotun_store::{Access, ModelRef, Query, Record, StoreHandle};
use sotun_types::{Error, FieldError, Result};
use uuid::Uuid;

use crate::access::access_for;

fn invalid(path: &str, code: &str, msg: impl Into<String>) -> Error {
    Error::validation(vec![FieldError::new(path, code, msg)])
}

fn object(input: &Value) -> Result<&Map<String, Value>> {
    static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
    match input {
        Value::Object(o) => Ok(o),
        Value::Null => Ok(EMPTY.get_or_init(Map::new)),
        _ => Err(invalid("", "validation.type", "the input must be a JSON object")),
    }
}

fn unknown_keys(o: &Map<String, Value>, allowed: &[&str]) -> Result<()> {
    let errs: Vec<FieldError> = o
        .keys()
        .filter(|k| !allowed.contains(&k.as_str()))
        .map(|k| {
            let hint = match sotun_model::util::suggest(k, allowed.iter().copied()) {
                Some(d) => format!("did you mean `{d}`?"),
                None => format!("allowed keys: {}", allowed.join(", ")),
            };
            FieldError::new(format!("/{k}"), "validation.unknown_key", format!("unknown input key `{k}`")).hint(hint)
        })
        .collect();
    if errs.is_empty() { Ok(()) } else { Err(Error::validation(errs)) }
}

fn id_of(o: &Map<String, Value>) -> Result<Uuid> {
    match o.get("id") {
        Some(Value::String(s)) => Uuid::parse_str(s).map_err(|_| invalid("/id", "validation.format", "`id` must be a UUID")),
        _ => Err(invalid("/id", "validation.required", "`id` is required")),
    }
}

fn version_of(o: &Map<String, Value>) -> Result<i64> {
    match o.get("version").and_then(Value::as_i64) {
        Some(v) if v >= 1 => Ok(v),
        _ => Err(Error::validation(vec![
            FieldError::new("/version", "validation.required", "`version` is required: the version number you read").hint("read the record first and send its `version` back"),
        ])),
    }
}

fn fields_of(o: &Map<String, Value>) -> Result<Record> {
    match o.get("fields") {
        Some(Value::Object(f)) => Ok(f.clone()),
        Some(_) => Err(invalid("/fields", "validation.type", "`fields` must be an object of field values")),
        None => Err(invalid("/fields", "validation.required", "`fields` is required")),
    }
}

fn string_list(v: &Value, path: &str) -> Result<Vec<String>> {
    let bad = || invalid(path, "validation.type", "expected a list of names");
    match v {
        Value::Array(a) => a.iter().map(|x| x.as_str().map(String::from).ok_or_else(bad)).collect(),
        Value::String(s) => Ok(s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()),
        _ => Err(bad()),
    }
}

fn query_of(o: &Map<String, Value>) -> Result<Query> {
    let mut q = Query::default();
    if let Some(f) = o.get("filter").filter(|f| !f.is_null()) {
        q.filter = Some(Filter::from_value(f).map_err(|e| Error::bad_request("query.bad_filter").detail(e))?);
    }
    if let Some(s) = o.get("sort").filter(|s| !s.is_null()) {
        q.sort = string_list(s, "/sort")?;
    }
    if let Some(l) = o.get("limit").filter(|l| !l.is_null()) {
        let n = l.as_u64().filter(|n| *n >= 1).ok_or_else(|| invalid("/limit", "validation.range", "`limit` must be a positive integer"))?;
        q.limit = Some(n.min(u32::MAX as u64) as u32);
    }
    if let Some(c) = o.get("cursor").filter(|c| !c.is_null()) {
        q.cursor = Some(c.as_str().ok_or_else(|| invalid("/cursor", "validation.type", "`cursor` is a string"))?.to_string());
    }
    if let Some(b) = o.get("include_archived").filter(|b| !b.is_null()) {
        q.include_archived = b.as_bool().ok_or_else(|| invalid("/include_archived", "validation.type", "expected true or false"))?;
    }
    if let Some(f) = o.get("fields").filter(|f| !f.is_null()) {
        q.fields = Some(string_list(f, "/fields")?);
    }
    Ok(q)
}

fn emit(ctx: &Ctx, m: &ModelRef, verb: &str, rec: &Record) {
    let payload = json!({ "app": m.app, "model": m.model, "id": rec.get("id"), "version": rec.get("version") });
    let kind = format!("{}.{}.{verb}.v1", m.app, m.model);
    ctx.kernel().emit(ctx, Event::new(kind, ctx.principal.tenant_id, payload));
}

pub async fn run(ctx: Ctx, m: ModelRef, model: Arc<ModelDef>, verb: &'static str, input: Value) -> Result<Value> {
    let store = ctx.resource::<StoreHandle>()?;
    let cap = format!("{}.{}.{verb}", m.app, m.model);
    let a: Access = access_for(&ctx, &cap, &model)?;
    let o = object(&input)?;
    let p = &ctx.principal;
    match verb {
        "list" => {
            unknown_keys(o, &["filter", "sort", "limit", "cursor", "include_archived", "fields"])?;
            let page = store.list(p, &m, &query_of(o)?, &a).await?;
            Ok(json!({ "items": page.items, "next_cursor": page.next_cursor }))
        }
        "get" => {
            unknown_keys(o, &["id", "fields"])?;
            Ok(Value::Object(store.get(p, &m, id_of(o)?, &a).await?))
        }
        "create" => {
            unknown_keys(o, &["fields"])?;
            let rec = store.create(p, &m, &fields_of(o)?, &a).await?;
            emit(&ctx, &m, "created", &rec);
            Ok(Value::Object(rec))
        }
        "update" => {
            unknown_keys(o, &["id", "version", "fields"])?;
            let rec = store.update(p, &m, id_of(o)?, version_of(o)?, &fields_of(o)?, &a).await?;
            emit(&ctx, &m, "updated", &rec);
            Ok(Value::Object(rec))
        }
        "delete" => {
            unknown_keys(o, &["id", "version"])?;
            let rec = store.delete(p, &m, id_of(o)?, version_of(o)?, &a).await?;
            emit(&ctx, &m, "deleted", &rec);
            Ok(Value::Object(rec))
        }
        _ => {
            unknown_keys(o, &["id"])?;
            let rec = store.restore(p, &m, id_of(o)?, &a).await?;
            emit(&ctx, &m, "restored", &rec);
            Ok(Value::Object(rec))
        }
    }
}
