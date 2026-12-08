//! Raw-body REST door for files (bytes in, bytes out). Everything still goes through the kernel,
//! so door, tenant, authorization and audit are the same as for `POST .../cap/files.file.upload`.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::extract::{FromRef, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Value, json};
use sotun_core::{ApiResult, Json};
use sotun_kernel::{Ctx, Kernel};
use sotun_tenancy::TenantCtx;
use sotun_types::{Door, Error};
use sqlx::PgPool;

use crate::service::FileService;

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    PgPool: FromRef<S>,
    Kernel: FromRef<S>,
{
    Router::new()
        .route("/api/v1/t/{slug}/files", get(list).post(upload))
        .route("/api/v1/t/{slug}/files/{id}", get(download).delete(remove))
}

type Params = Path<HashMap<String, String>>;

fn id_of(p: &HashMap<String, String>) -> Value {
    json!(p.get("id").cloned().unwrap_or_default())
}

async fn run(kernel: &Kernel, t: TenantCtx, cap: &str, input: Value) -> sotun_types::Result<Value> {
    kernel
        .execute(Ctx::new(kernel, t.principal, Door::Http), cap, input)
        .await
}

async fn upload(
    State(kernel): State<Kernel>,
    t: TenantCtx,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let max = kernel.resource::<FileService>()?.max_bytes();
    let bytes = axum::body::to_bytes(body, max + 1).await.map_err(|_| {
        Error::new(413, "file.too_large").detail(format!("the limit is {max} bytes"))
    })?;
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let out = run(
        &kernel,
        t,
        "files.file.upload",
        json!({
            "name": q.get("name").map(String::as_str).unwrap_or("file"),
            "content_type": ct,
            "data_base64": B64.encode(&bytes),
        }),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(out)))
}

async fn list(
    State(kernel): State<Kernel>,
    t: TenantCtx,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let mut input = serde_json::Map::new();
    if let Some(l) = q.get("limit") {
        input.insert(
            "limit".into(),
            json!(l.parse::<u64>().map_err(|_| {
                Error::bad_request("query.bad_limit").detail("`limit` must be a positive integer")
            })?),
        );
    }
    if let Some(b) = q.get("before_id") {
        input.insert("before_id".into(), json!(b));
    }
    Ok(Json(
        run(&kernel, t, "files.file.list", Value::Object(input)).await?,
    ))
}

async fn remove(
    State(kernel): State<Kernel>,
    t: TenantCtx,
    Path(p): Params,
) -> ApiResult<Json<Value>> {
    Ok(Json(
        run(&kernel, t, "files.file.delete", json!({ "id": id_of(&p) })).await?,
    ))
}

/// Raster images the browser may show inline; everything else is always an attachment.
fn inline_ok(ct: &str) -> bool {
    matches!(ct, "image/png" | "image/jpeg" | "image/gif" | "image/webp")
}

fn ascii_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn pct(name: &str) -> String {
    crate::s3::uri_encode(name, false)
}

async fn download(
    State(kernel): State<Kernel>,
    t: TenantCtx,
    Path(p): Params,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let out = run(
        &kernel,
        t,
        "files.file.download",
        json!({ "id": id_of(&p) }),
    )
    .await?;
    let file = &out["file"];
    let ct = file["content_type"]
        .as_str()
        .unwrap_or("application/octet-stream");
    let name = file["name"].as_str().unwrap_or("file");
    let bytes = B64
        .decode(out["data_base64"].as_str().unwrap_or_default())
        .map_err(|_| Error::internal())?;
    let inline = q.contains_key("inline") && inline_ok(ct);
    let disp = format!(
        "{}; filename=\"{}\"; filename*=UTF-8''{}",
        if inline { "inline" } else { "attachment" },
        ascii_name(name),
        pct(name)
    );
    let mut res = (StatusCode::OK, bytes).into_response();
    let h = res.headers_mut();
    let hv =
        |s: &str| HeaderValue::from_str(s).unwrap_or_else(|_| HeaderValue::from_static("file"));
    h.insert(header::CONTENT_TYPE, hv(ct));
    h.insert(header::CONTENT_DISPOSITION, hv(&disp));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    Ok(res)
}
