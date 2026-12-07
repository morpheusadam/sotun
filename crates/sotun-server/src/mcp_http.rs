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
use sotun_mcp::{Caller, McpServer};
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

fn reply(out: Option<Value>) -> Response {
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
    let operator = user.user.is_operator;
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
            user_id: Some(user.user.id),
            tenant_id: Some(tenant.id),
            roles,
            operator,
        });
    }
    let Some(tenant_id) = user.token_tenant else {
        return Ok(user.principal());
    };
    let mut tx = sotun_db::begin_scoped(pool, Some(user.user.id), None).await?;
    let roles: Option<(Vec<String>,)> = sqlx::query_as(
        "select roles from sotun.memberships where tenant_id = $1 and user_id = sotun.uid()",
    )
    .bind(tenant_id)
    .fetch_optional(tx.conn())
    .await?;
    tx.commit().await?;
    let (roles,) = roles.ok_or_else(|| Error::not_found("tenant.not_found"))?;
    Ok(Principal {
        user_id: Some(user.user.id),
        tenant_id: Some(tenant_id),
        roles,
        operator,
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
    let caller = Caller {
        principal: t.principal,
        idempotency_key: idem(&headers),
    };
    Ok(reply(mcp.handle_bytes(&caller, &body).await))
}
