//! MCP over Streamable HTTP (spec 2025-11-25), stateless: `POST /mcp` and `POST /mcp/{slug}`.
//!
//! Authentication is exactly the REST one: the `AuthUser` / `TenantCtx` extractors accept an API
//! token (`Authorization: Bearer stn_...`), a session bearer or the session cookie (writes with a
//! cookie need `X-Sotun`). The principal is built here from the verified credential and handed to
//! [`sotun_mcp::McpServer`]; nothing in the JSON-RPC message can change it. Tool calls then go
//! through `Kernel::execute` like every other door.
//!
//! - `POST /mcp/{slug}`: the workspace is the path slug (membership checked, row-level security).
//! - `POST /mcp`: global capabilities; when the token is pinned to a workspace that workspace is
//!   used (so a client config needs only the URL and the token).
//! - Replies: `200` with one JSON-RPC response (JSON, no SSE), `202` with no body for notifications
//!   and responses, `405` for `GET` / `DELETE` (no server-initiated stream, no sessions).
//! - `Origin`, when present, must match the `Host` or the configured public URL (DNS rebinding).

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde_json::Value;
use sotun_auth::AuthUser;
use sotun_core::{ApiError, Config};
use sotun_mcp::{Caller, McpServer, RATE_LIMITED, SUPPORTED_PROTOCOLS};
use sotun_tenancy::TenantCtx;
use sotun_types::{Error, Principal, Result};
use sqlx::PgPool;

use crate::{AppState, idem};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/mcp",
            post(mcp_global).get(not_allowed).delete(not_allowed),
        )
        .route(
            "/mcp/{slug}",
            post(mcp_tenant).get(not_allowed).delete(not_allowed),
        )
}

async fn not_allowed() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST")],
        "this MCP endpoint answers POST only (no server-sent stream, no sessions)",
    )
        .into_response()
}

fn host_of(origin: &str) -> &str {
    origin
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(origin)
        .split('/')
        .next()
        .unwrap_or("")
}

/// `Origin` check required by the transport spec.
fn check_origin(headers: &HeaderMap, cfg: &Config) -> Result<()> {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return Ok(());
    };
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let o = host_of(origin);
    if o.eq_ignore_ascii_case(host) || o.eq_ignore_ascii_case(host_of(&cfg.public_url)) {
        return Ok(());
    }
    Err(Error::forbidden("mcp.origin_not_allowed").detail(format!("Origin `{origin}` does not match this server; call MCP from a native client or the same origin")))
}

/// `MCP-Protocol-Version`, when sent, must be a revision this server speaks.
fn check_protocol(headers: &HeaderMap) -> Result<()> {
    match headers
        .get("mcp-protocol-version")
        .and_then(|v| v.to_str().ok())
    {
        Some(v) if !SUPPORTED_PROTOCOLS.contains(&v) => Err(Error::bad_request(
            "mcp.unsupported_protocol_version",
        )
        .detail(format!(
            "`{v}` is not supported; use one of {}",
            SUPPORTED_PROTOCOLS.join(", ")
        ))),
        _ => Ok(()),
    }
}

/// Seconds to wait when the whole reply is rate limited (one error, or a batch of only errors).
fn rate_limited_secs(v: &Value) -> Option<u64> {
    let one = |x: &Value| -> Option<u64> {
        let e = x.get("error")?;
        (e.get("code")?.as_i64()? == RATE_LIMITED).then(|| {
            e.pointer("/data/retry_after_secs")
                .and_then(Value::as_u64)
                .unwrap_or(1)
        })
    };
    match v {
        Value::Array(a) if !a.is_empty() => a
            .iter()
            .map(one)
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .min(),
        other => one(other),
    }
}

fn reply(out: Option<Value>) -> Response {
    if let Some(secs) = out.as_ref().and_then(rate_limited_secs) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [
                (header::CONTENT_TYPE, "application/json".to_string()),
                (header::RETRY_AFTER, secs.to_string()),
            ],
            out.map(|v| v.to_string()).unwrap_or_default(),
        )
            .into_response();
    }
    match out {
        Some(v) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            v.to_string(),
        )
            .into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// The principal an MCP caller acts as. `slug` picks the workspace (membership checked; a token
/// pinned to another workspace is refused); without it a pinned token uses its own workspace and
/// anything else stays global. Shared with `sotun mcp` (stdio) so both doors resolve identically.
pub async fn principal_for(
    pool: &PgPool,
    user: &AuthUser,
    slug: Option<&str>,
) -> Result<Principal> {
    if let Some(slug) = slug {
        let (tenant, roles) = sotun_tenancy::service::resolve(pool, user.user.id, slug)
            .await?
            .ok_or_else(|| Error::not_found("tenant.not_found"))?;
        if let Some(pin) = user.token_tenant
            && pin != tenant.id
        {
            return Err(Error::forbidden("auth.token_tenant_mismatch"));
        }
        return Ok(Principal {
            tenant_id: Some(tenant.id),
            roles,
            ..user.principal()
        });
    }
    let Some(tenant_id) = user.token_tenant else {
        return Ok(user.principal());
    };
    let mut tx = sotun_db::begin_scoped(pool, Some(user.user.id), None).await?;
    let roles: Option<(Vec<String>,)> = sqlx::query_as(
        "select roles from sotun.memberships where tenant_id = $1 and user_id = sotun.uid() and disabled_at is null",
    )
    .bind(tenant_id)
    .fetch_optional(tx.conn())
    .await?;
    tx.commit().await?;
    let (roles,) = roles.ok_or_else(|| Error::not_found("tenant.not_found"))?;
    Ok(Principal {
        tenant_id: Some(tenant_id),
        roles,
        ..user.principal()
    })
}

async fn mcp_global(
    State(mcp): State<McpServer>,
    State(pool): State<PgPool>,
    State(cfg): State<Config>,
    user: AuthUser,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> std::result::Result<Response, ApiError> {
    check_origin(&headers, &cfg)?;
    check_protocol(&headers)?;
    let principal = principal_for(&pool, &user, None).await?;
    let caller = Caller {
        principal,
        idempotency_key: idem(&headers),
    };
    Ok(reply(mcp.handle_bytes(&caller, &body).await))
}

async fn mcp_tenant(
    State(mcp): State<McpServer>,
    State(cfg): State<Config>,
    t: TenantCtx,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> std::result::Result<Response, ApiError> {
    check_origin(&headers, &cfg)?;
    check_protocol(&headers)?;
    let caller = Caller {
        principal: t.principal,
        idempotency_key: idem(&headers),
    };
    Ok(reply(mcp.handle_bytes(&caller, &body).await))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn limited(secs: u64) -> Value {
        json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": RATE_LIMITED, "message": "x", "data": { "retry_after_secs": secs } } })
    }

    #[test]
    fn a_rate_limited_reply_is_http_429_with_retry_after() {
        let r = reply(Some(limited(17)));
        assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(r.headers().get(header::RETRY_AFTER).unwrap(), "17");
    }

    #[test]
    fn a_batch_is_429_only_when_every_item_is_limited() {
        assert_eq!(rate_limited_secs(&json!([limited(5), limited(9)])), Some(5));
        let ok = json!({ "jsonrpc": "2.0", "id": 2, "result": {} });
        assert_eq!(rate_limited_secs(&json!([limited(5), ok])), None);
        assert_eq!(reply(Some(ok_one())).status(), StatusCode::OK);
        assert_eq!(reply(None).status(), StatusCode::ACCEPTED);
    }

    fn ok_one() -> Value {
        json!({ "jsonrpc": "2.0", "id": 2, "result": {} })
    }

    #[test]
    fn protocol_header_must_be_a_supported_revision() {
        let mut h = HeaderMap::new();
        assert!(check_protocol(&h).is_ok());
        h.insert("mcp-protocol-version", "2026-07-28".parse().unwrap());
        assert!(check_protocol(&h).is_ok());
        h.insert("mcp-protocol-version", "2024-11-05".parse().unwrap());
        assert!(check_protocol(&h).is_ok());
        h.insert("mcp-protocol-version", "1999-01-01".parse().unwrap());
        assert!(check_protocol(&h).is_err());
    }
}
