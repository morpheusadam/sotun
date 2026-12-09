//! Raw-body REST door for files (bytes in, bytes out). Everything still goes through the kernel,
//! so door, tenant, authorization and audit are the same as for `POST .../cap/files.file.upload`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{FromRef, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use sotun_core::{ApiResult, Json};
use sotun_kernel::{Ctx, Kernel};
use sotun_tenancy::TenantCtx;
use sotun_types::{Door, Error};
use sqlx::PgPool;
use tokio::io::AsyncWriteExt as _;

use crate::service::{FileService, Staged, is_media};
use crate::store::storage_failed;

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

/// Longest pause between two pieces of an upload. This route has no total request timeout.
const IDLE: Duration = Duration::from_secs(60);

/// Write the body to disk piece by piece, hashing as it goes.
async fn collect(
    body: Body,
    dir: PathBuf,
    max: usize,
    tenant: Option<uuid::Uuid>,
) -> sotun_types::Result<Staged> {
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| storage_failed("create staging dir", e))?;
    let path = dir.join(uuid::Uuid::new_v4().simple().to_string());
    // from here on, dropping `staged` removes the file
    let mut staged = Staged {
        path: path.clone(),
        tenant,
        size: 0,
        sha256: String::new(),
        head: Vec::new(),
    };
    let mut file = tokio::fs::File::create(&path)
        .await
        .map_err(|e| storage_failed("create staged", e))?;
    let mut hash = Sha256::new();
    let mut data = body.into_data_stream();
    loop {
        let next = tokio::time::timeout(IDLE, data.next())
            .await
            .map_err(|_| Error::new(408, "file.upload_stalled"))?;
        let Some(chunk) = next else { break };
        let chunk = chunk.map_err(|_| Error::bad_request("file.upload_broken"))?;
        staged.size += chunk.len() as u64;
        if staged.size > max as u64 {
            return Err(
                Error::new(413, "file.too_large").detail(format!("the limit is {max} bytes"))
            );
        }
        let missing = 16usize.saturating_sub(staged.head.len()).min(chunk.len());
        staged.head.extend_from_slice(&chunk[..missing]);
        hash.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|e| storage_failed("write staged", e))?;
    }
    file.flush()
        .await
        .map_err(|e| storage_failed("write staged", e))?;
    staged.sha256 = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(staged)
}

async fn upload(
    State(kernel): State<Kernel>,
    t: TenantCtx,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let svc = kernel.resource::<FileService>()?;
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    // refuse a wrong type or a declared size over the limit before reading anything
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    svc.check_type(ct, declared)?;
    // nobody without the permission may fill the disk
    kernel.check_access(
        &Ctx::new(&kernel, t.principal.clone(), Door::Http),
        "files.file.upload",
    )?;
    let staged = collect(
        body,
        svc.staging_dir(),
        svc.limit_for(ct),
        t.principal.tenant_id,
    )
    .await?;
    let ticket = svc.stage(staged);
    let out = run(
        &kernel,
        t,
        "files.file.upload",
        json!({
            "name": q.get("name").map(String::as_str).unwrap_or("file"),
            "content_type": ct,
            "upload_ticket": ticket.id,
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

/// Raster images, audio and video may be shown inline; everything else is always an attachment.
fn inline_ok(ct: &str) -> bool {
    matches!(ct, "image/png" | "image/jpeg" | "image/gif" | "image/webp") || is_media(ct)
}

/// One `bytes=` range as `(start, length)`. `Ok(None)` means: send the whole file (no header,
/// a form we do not serve such as several ranges, or nonsense). `Err` means unsatisfiable.
fn byte_range(header: &str, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some((from, to)) = header
        .strip_prefix("bytes=")
        .and_then(|r| r.trim().split_once('-'))
    else {
        return Ok(None);
    };
    let num = |s: &str| s.parse::<u64>().ok();
    let (start, end) = match (from, to) {
        ("", n) => match num(n) {
            Some(0) => return Err(()),
            Some(n) => (size.saturating_sub(n), size.saturating_sub(1)),
            None => return Ok(None),
        },
        (a, "") => match num(a) {
            Some(a) => (a, size.saturating_sub(1)),
            None => return Ok(None),
        },
        (a, b) => match (num(a), num(b)) {
            (Some(a), Some(b)) if a <= b => (a, b.min(size.saturating_sub(1))),
            _ => return Ok(None),
        },
    };
    if start >= size {
        return Err(());
    }
    Ok(Some((start, end - start + 1)))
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
    headers: HeaderMap,
) -> ApiResult<Response> {
    // the capability decides who may read; the bytes are then streamed from the store
    let ctx = Ctx::new(&kernel, t.principal.clone(), Door::Http);
    let out = run(
        &kernel,
        t,
        "files.file.download",
        json!({ "id": id_of(&p), "meta_only": true }),
    )
    .await?;
    let id = out["file"]["id"]
        .as_str()
        .and_then(|s| uuid::Uuid::try_parse(s).ok())
        .ok_or_else(Error::internal)?;
    let svc = kernel.resource::<FileService>()?;
    let pool = kernel.resource::<PgPool>()?;
    let (file, key) = svc.locate(&pool, &ctx, id).await?;
    let (ct, name, size) = (
        file.content_type.as_str(),
        file.name.as_str(),
        file.size as u64,
    );
    let etag = format!("\"{}\"", file.sha256);
    let text = |h| headers.get(h).and_then(|v| v.to_str().ok());
    // `If-Range` with another version: the client's part is stale, send everything
    let wanted = text(header::RANGE).filter(|_| text(header::IF_RANGE).is_none_or(|v| v == etag));
    let range = match wanted.map(|r| byte_range(r, size)).unwrap_or(Ok(None)) {
        Ok(r) => r,
        Err(()) => {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{size}"))],
            )
                .into_response());
        }
    };
    let inline = q.contains_key("inline") && inline_ok(ct);
    let disp = format!(
        "{}; filename=\"{}\"; filename*=UTF-8''{}",
        if inline { "inline" } else { "attachment" },
        ascii_name(name),
        pct(name)
    );
    let mut res = Body::from_stream(svc.read(key, range).await?).into_response();
    let hv =
        |s: &str| HeaderValue::from_str(s).unwrap_or_else(|_| HeaderValue::from_static("file"));
    if let Some((start, len)) = range {
        *res.status_mut() = StatusCode::PARTIAL_CONTENT;
        res.headers_mut().insert(
            header::CONTENT_RANGE,
            hv(&format!("bytes {start}-{}/{size}", start + len - 1)),
        );
    }
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, hv(ct));
    h.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from(range.map_or(size, |r| r.1)),
    );
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(header::ETAG, hv(&etag));
    h.insert(header::CONTENT_DISPOSITION, hv(&disp));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        // a browser that opens a media file by itself must be allowed to load it
        HeaderValue::from_static(if inline && is_media(ct) {
            "sandbox; default-src 'none'; media-src 'self'"
        } else {
            "sandbox; default-src 'none'"
        }),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::byte_range;

    #[test]
    fn single_byte_ranges() {
        for (h, want) in [
            ("bytes=0-3", Ok(Some((0, 4)))),
            ("bytes=4-", Ok(Some((4, 6)))),
            ("bytes=-3", Ok(Some((7, 3)))),
            ("bytes=-99", Ok(Some((0, 10)))),
            ("bytes=8-99", Ok(Some((8, 2)))),
            ("bytes=10-", Err(())),
            ("bytes=-0", Err(())),
            ("bytes=5-2", Ok(None)),
            ("bytes=0-1,3-4", Ok(None)),
            ("items=0-1", Ok(None)),
        ] {
            assert_eq!(byte_range(h, 10), want, "{h}");
        }
    }
}
