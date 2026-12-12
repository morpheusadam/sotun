use axum::Router;
use axum::extract::{FromRef, Path, State};
use axum::routing::{get, patch, post};
use serde::Deserialize;
use serde_json::{Value, json};
use sotun_auth::AuthUser;
use sotun_core::{ApiResult, Config, Json};
use sotun_types::Error;
use sqlx::PgPool;
use uuid::Uuid;

use crate::service::{self, TenantCtx};

/// Tenancy routes: `/api/v1/tenants`, `/api/v1/t/{slug}`, members, invites.
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    PgPool: FromRef<S>,
    Config: FromRef<S>,
{
    Router::new()
        .route("/api/v1/tenants", get(list).post(create))
        .route("/api/v1/t/{slug}", get(show))
        .route("/api/v1/t/{slug}/members", get(members))
        .route(
            "/api/v1/t/{slug}/members/{user_id}",
            patch(set_roles).delete(remove),
        )
        .route(
            "/api/v1/t/{slug}/members/{user_id}/password",
            post(reset_password),
        )
        .route("/api/v1/t/{slug}/invites", post(invite))
        .route("/api/v1/invites/accept", post(accept))
}

/// A token pinned to one workspace must not reach beyond it: it may not list the user's other
/// workspaces, create new ones or accept invites to others (SEC-2).
fn not_pinned(user: &AuthUser) -> std::result::Result<(), sotun_core::ApiError> {
    if user.is_pinned_token() {
        return Err(Error::forbidden("auth.token_pinned")
            .detail("this API token is pinned to one workspace; use an unpinned token or sign in")
            .into());
    }
    Ok(())
}

#[derive(Deserialize)]
struct CreateIn {
    slug: String,
    name: String,
}

async fn create(
    State(pool): State<PgPool>,
    State(cfg): State<Config>,
    user: AuthUser,
    Json(i): Json<CreateIn>,
) -> ApiResult<Json<Value>> {
    not_pinned(&user)?;
    // only a signed-in operator session is exempt from the quota, never an operator's API token
    let cap = if user.principal().operator {
        0
    } else {
        cfg.max_tenants_per_user
    };
    let t = service::create_tenant(&pool, user.user.id, &i.slug, &i.name, cap).await?;
    Ok(Json(json!({ "tenant": t, "roles": ["owner"] })))
}

async fn list(State(pool): State<PgPool>, user: AuthUser) -> ApiResult<Json<Value>> {
    not_pinned(&user)?;
    let items: Vec<Value> = service::my_tenants(&pool, user.user.id)
        .await?
        .into_iter()
        .map(|(t, roles)| json!({ "tenant": t, "roles": roles }))
        .collect();
    Ok(Json(json!({ "items": items })))
}

async fn show(ctx: TenantCtx) -> Json<Value> {
    Json(json!({ "tenant": ctx.tenant, "roles": ctx.principal.roles }))
}

async fn members(State(pool): State<PgPool>, ctx: TenantCtx) -> ApiResult<Json<Value>> {
    Ok(Json(
        json!({ "items": service::members(&pool, &ctx.principal).await? }),
    ))
}

#[derive(Deserialize)]
struct RolesIn {
    roles: Vec<String>,
}

async fn set_roles(
    State(pool): State<PgPool>,
    ctx: TenantCtx,
    Path((_, user_id)): Path<(String, Uuid)>,
    Json(i): Json<RolesIn>,
) -> ApiResult<Json<Value>> {
    ctx.require_admin()?;
    service::set_roles(&pool, &ctx.principal, user_id, i.roles).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct PasswordIn {
    new_password: String,
}

/// Plain REST like the self-service change: a password never goes through a capability.
async fn reset_password(
    State(pool): State<PgPool>,
    ctx: TenantCtx,
    Path((_, user_id)): Path<(String, Uuid)>,
    Json(i): Json<PasswordIn>,
) -> ApiResult<Json<Value>> {
    ctx.require_admin()?;
    service::reset_member_password(&pool, &ctx.principal, user_id, &i.new_password).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn remove(
    State(pool): State<PgPool>,
    ctx: TenantCtx,
    Path((_, user_id)): Path<(String, Uuid)>,
) -> ApiResult<Json<Value>> {
    if Some(user_id) != ctx.principal.user_id {
        ctx.require_admin()?;
    }
    service::remove_member(&pool, &ctx.principal, user_id).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct InviteIn {
    email: String,
    #[serde(default = "default_roles")]
    roles: Vec<String>,
}
fn default_roles() -> Vec<String> {
    vec!["member".into()]
}

async fn invite(
    State(pool): State<PgPool>,
    ctx: TenantCtx,
    Json(i): Json<InviteIn>,
) -> ApiResult<Json<Value>> {
    ctx.require_admin()?;
    let (id, token) = service::invite(&pool, &ctx.principal, &i.email, i.roles).await?;
    Ok(Json(
        json!({ "id": id, "token": token, "note": "shown once; send it to the invitee" }),
    ))
}

#[derive(Deserialize)]
struct AcceptIn {
    token: String,
}

async fn accept(
    State(pool): State<PgPool>,
    user: AuthUser,
    Json(i): Json<AcceptIn>,
) -> ApiResult<Json<Value>> {
    not_pinned(&user)?;
    let t = service::accept_invite(&pool, user.user.id, &i.token).await?;
    Ok(Json(json!({ "tenant": t })))
}
