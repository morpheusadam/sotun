//! REST door for model records: a thin translation onto the standard CRUD capabilities, so the
//! kernel checks (door, tenant, authorization) and the engine (scope, masks, events) apply
//! exactly as for `POST /api/v1/t/{slug}/cap/{id}`.
//!
//! | Route                                          | Capability          |
//! |------------------------------------------------|---------------------|
//! | `GET    /api/v1/t/{slug}/{app}/{model}`        | `{app}.{model}.list`   |
//! | `POST   /api/v1/t/{slug}/{app}/{model}`        | `{app}.{model}.create` |
//! | `GET    /api/v1/t/{slug}/{app}/{model}/{id}`   | `{app}.{model}.get`    |
//! | `PATCH  /api/v1/t/{slug}/{app}/{model}/{id}`   | `{app}.{model}.update` |
//! | `DELETE /api/v1/t/{slug}/{app}/{model}/{id}`   | `{app}.{model}.delete` |
//! | `POST   /api/v1/t/{slug}/{app}/{model}/{id}/restore` | `{app}.{model}.restore` |
//!
//! Bodies are plain: `POST` and `PATCH` send the field values as one JSON object. The version
//! you read goes in `If-Match` (`"3"` or `3`); `DELETE` also accepts `?version=3`. Single-record
//! responses carry `ETag: "<version>"`. List query parameters: `filter` (JSON), `sort`
//! (`-created_at,name`), `limit`, `cursor`, `include_archived`, `fields` (comma separated).

use std::collections::HashMap;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::routing::{get, post};
use serde_json::{Map, Value, json};
use sotun_core::{ApiResult, Json};
use sotun_kernel::{Ctx, Kernel};
use sotun_tenancy::OptTenantCtx;
use sotun_types::{Door, Error, FieldError, Result};

use crate::{AppState, idem, parse_body};
use sotun_auth::limit::{ClientIp, anon_write_guard};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/t/{slug}/{app}/{model}", get(list).post(create))
        .route(
            "/api/v1/t/{slug}/{app}/{model}/{id}",
            get(read).patch(update).delete(remove),
        )
        .route("/api/v1/t/{slug}/{app}/{model}/{id}/restore", post(restore))
}

type Params = Path<HashMap<String, String>>;

fn cap_id(p: &HashMap<String, String>, verb: &str) -> String {
    format!(
        "{}.{}.{verb}",
        p.get("app").map(String::as_str).unwrap_or_default(),
        p.get("model").map(String::as_str).unwrap_or_default()
    )
}

fn record_id(p: &HashMap<String, String>) -> Value {
    json!(p.get("id").cloned().unwrap_or_default())
}

async fn call(
    kernel: &Kernel,
    t: OptTenantCtx,
    headers: &HeaderMap,
    id: &str,
    input: Value,
) -> Result<Value> {
    let ctx = Ctx::new(kernel, t.principal, Door::Http)
        .with_idempotency_key(idem(headers))
        .with_session(t.session);
    kernel.execute(ctx, id, input).await
}

/// `ETag` from the record's `version`.
fn etag(rec: &Value) -> HeaderMap {
    let mut h = HeaderMap::new();
    if let Some(v) = rec.get("version").and_then(Value::as_i64)
        && let Ok(val) = HeaderValue::from_str(&format!("\"{v}\""))
    {
        h.insert(header::ETAG, val);
    }
    h
}

/// The version the caller read: `If-Match` header, else `?version=`.
fn version_from(headers: &HeaderMap, query: &HashMap<String, String>) -> Result<i64> {
    let raw = headers
        .get(header::IF_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| query.get("version").cloned());
    let parsed = raw
        .as_deref()
        .map(|s| s.trim().trim_start_matches("W/").trim_matches('"'))
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|v| *v >= 1);
    parsed.ok_or_else(|| {
        Error::validation(vec![
            FieldError::new(
                "/version",
                "validation.required",
                "send the version you read",
            )
            .hint("header `If-Match: \"3\"` (the `version` of the record you read)"),
        ])
    })
}

fn body_object(body: &[u8]) -> Result<Value> {
    let v = parse_body(body)?;
    if v.is_object() {
        Ok(v)
    } else {
        Err(Error::bad_request("request.invalid_body")
            .detail("the body must be a JSON object of field values"))
    }
}

async fn list(
    State(kernel): State<Kernel>,
    t: OptTenantCtx,
    Path(p): Params,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let mut input = Map::new();
    for (k, v) in q {
        let val = match k.as_str() {
            "filter" => serde_json::from_str::<Value>(&v).map_err(|e| {
                Error::bad_request("query.bad_filter").detail(format!("`filter` must be JSON: {e}"))
            })?,
            "limit" => json!(v.parse::<u64>().map_err(|_| {
                Error::bad_request("query.bad_limit").detail("`limit` must be a positive integer")
            })?),
            "include_archived" => json!(matches!(v.as_str(), "true" | "1")),
            _ => json!(v),
        };
        input.insert(k, val);
    }
    Ok(Json(
        call(
            &kernel,
            t,
            &headers,
            &cap_id(&p, "list"),
            Value::Object(input),
        )
        .await?,
    ))
}

async fn create(
    State(kernel): State<Kernel>,
    t: OptTenantCtx,
    ClientIp(ip): ClientIp,
    Path(p): Params,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<(StatusCode, HeaderMap, Json<Value>)> {
    if t.anonymous {
        anon_write_guard(ip.as_deref())?;
    }
    let fields = body_object(&body)?;
    let rec = call(
        &kernel,
        t,
        &headers,
        &cap_id(&p, "create"),
        json!({ "fields": fields }),
    )
    .await?;
    Ok((StatusCode::CREATED, etag(&rec), Json(rec)))
}

async fn read(
    State(kernel): State<Kernel>,
    t: OptTenantCtx,
    Path(p): Params,
    headers: HeaderMap,
) -> ApiResult<(HeaderMap, Json<Value>)> {
    let rec = call(
        &kernel,
        t,
        &headers,
        &cap_id(&p, "get"),
        json!({ "id": record_id(&p) }),
    )
    .await?;
    Ok((etag(&rec), Json(rec)))
}

async fn update(
    State(kernel): State<Kernel>,
    t: OptTenantCtx,
    ClientIp(ip): ClientIp,
    Path(p): Params,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<(HeaderMap, Json<Value>)> {
    if t.anonymous {
        anon_write_guard(ip.as_deref())?;
    }
    let fields = body_object(&body)?;
    let version = version_from(&headers, &q)?;
    let rec = call(
        &kernel,
        t,
        &headers,
        &cap_id(&p, "update"),
        json!({ "id": record_id(&p), "version": version, "fields": fields }),
    )
    .await?;
    Ok((etag(&rec), Json(rec)))
}

async fn remove(
    State(kernel): State<Kernel>,
    t: OptTenantCtx,
    ClientIp(ip): ClientIp,
    Path(p): Params,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    if t.anonymous {
        anon_write_guard(ip.as_deref())?;
    }
    let version = version_from(&headers, &q)?;
    Ok(Json(
        call(
            &kernel,
            t,
            &headers,
            &cap_id(&p, "delete"),
            json!({ "id": record_id(&p), "version": version }),
        )
        .await?,
    ))
}

async fn restore(
    State(kernel): State<Kernel>,
    t: OptTenantCtx,
    ClientIp(ip): ClientIp,
    Path(p): Params,
    headers: HeaderMap,
) -> ApiResult<(HeaderMap, Json<Value>)> {
    if t.anonymous {
        anon_write_guard(ip.as_deref())?;
    }
    let rec = call(
        &kernel,
        t,
        &headers,
        &cap_id(&p, "restore"),
        json!({ "id": record_id(&p) }),
    )
    .await?;
    Ok((etag(&rec), Json(rec)))
}
