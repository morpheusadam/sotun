//! REST door of local-first sync: thin translations onto `sotun.sync.*`, so the kernel checks and
//! the engine rules apply exactly as for `POST /api/v1/t/{slug}/cap/{id}`.
//!
//! | Route                                       | Capability             |
//! |---------------------------------------------|------------------------|
//! | `GET  /api/v1/t/{slug}/_sync/changes`       | `sotun.sync.pull`      |
//! | `POST /api/v1/t/{slug}/_sync/push`          | `sotun.sync.push`      |
//! | `GET  /api/v1/t/{slug}/_sync/conflicts`     | `sotun.sync.conflicts` |
//!
//! `changes` takes `?since=<cursor>&limit=<n>`, `conflicts` takes `?after=<id>&limit=<n>`. The
//! `_sync` segment cannot be an app key (keys start with a letter), so it never shadows a model.

use std::collections::HashMap;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use serde_json::{Map, Value, json};
use sotun_core::{ApiResult, Json};
use sotun_kernel::{Ctx, Kernel};
use sotun_tenancy::TenantCtx;
use sotun_types::{Door, Error, Result};

use crate::{AppState, idem, parse_body};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/t/{slug}/_sync/changes", get(changes))
        .route("/api/v1/t/{slug}/_sync/push", post(push))
        .route("/api/v1/t/{slug}/_sync/conflicts", get(conflicts))
}

async fn call(
    kernel: &Kernel,
    t: TenantCtx,
    headers: &HeaderMap,
    id: &str,
    input: Value,
) -> Result<Value> {
    let ctx = Ctx::new(kernel, t.principal, Door::Http)
        .with_idempotency_key(idem(headers))
        .with_session(t.auth.session);
    kernel.execute(ctx, id, input).await
}

/// Integer query parameters only; anything else is a clear 400 instead of a silent default.
fn ints(q: HashMap<String, String>, allowed: &[&str]) -> Result<Value> {
    let mut out = Map::new();
    for (k, v) in q {
        if !allowed.contains(&k.as_str()) {
            return Err(Error::bad_request("query.unknown_param")
                .detail(format!("`{k}` is not a parameter here")));
        }
        let n: i64 = v.parse().map_err(|_| {
            Error::bad_request("query.bad_number").detail(format!("`{k}` must be an integer"))
        })?;
        out.insert(k, json!(n));
    }
    Ok(Value::Object(out))
}

async fn changes(
    State(kernel): State<Kernel>,
    t: TenantCtx,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let input = ints(q, &["since", "limit"])?;
    Ok(Json(
        call(&kernel, t, &headers, "sotun.sync.pull", input).await?,
    ))
}

async fn push(
    State(kernel): State<Kernel>,
    t: TenantCtx,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<Value>> {
    let input = parse_body(&body)?;
    Ok(Json(
        call(&kernel, t, &headers, "sotun.sync.push", input).await?,
    ))
}

async fn conflicts(
    State(kernel): State<Kernel>,
    t: TenantCtx,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let input = ints(q, &["after", "limit"])?;
    Ok(Json(
        call(&kernel, t, &headers, "sotun.sync.conflicts", input).await?,
    ))
}
