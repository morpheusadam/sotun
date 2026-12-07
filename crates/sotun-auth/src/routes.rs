use axum::extract::{FromRef, Path, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use serde::Deserialize;
use serde_json::{Value, json};
use sotun_core::secret::{clear_cookie, cookie_value, set_cookie};
use sotun_core::{ApiResult, Config, Json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::service::{self, AuthUser, SESSION_COOKIE, SESSION_DAYS};

/// `/api/v1/auth/*`. Mount with `.merge(sotun_auth::router())` on a state that provides
/// `PgPool` and `Config` through `FromRef`.
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    PgPool: FromRef<S>,
    Config: FromRef<S>,
{
    Router::new()
        .route("/api/v1/auth/signup", post(signup))
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/me", get(me))
        .route("/api/v1/auth/tokens", get(list_tokens).post(create_token))
        .route("/api/v1/auth/tokens/{id}", delete(revoke_token))
}

#[derive(Deserialize)]
struct SignupIn {
    email: String,
    password: String,
    #[serde(default)]
    display_name: String,
}

#[derive(Deserialize)]
struct LoginIn {
    email: String,
    password: String,
}

fn client_meta(h: &HeaderMap) -> (Option<String>, Option<String>) {
    let ip = h.get("x-forwarded-for").and_then(|v| v.to_str().ok()).map(|s| s.split(',').next().unwrap_or("").trim().to_string());
    let ua = h.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).map(|s| s.chars().take(300).collect());
    (ip, ua)
}

fn with_session(cfg: &Config, token: &str, body: Value) -> Response {
    let mut res = Json(body).into_response();
    if let Ok(v) = HeaderValue::from_str(&set_cookie(SESSION_COOKIE, token, SESSION_DAYS * 86400, cfg.secure_cookies())) {
        res.headers_mut().insert(header::SET_COOKIE, v);
    }
    res
}

async fn signup(State(pool): State<PgPool>, State(cfg): State<Config>, headers: HeaderMap, Json(i): Json<SignupIn>) -> ApiResult<Response> {
    let user = service::signup(&pool, &i.email, &i.password, &i.display_name).await?;
    let (ip, ua) = client_meta(&headers);
    let token = service::open_session(&pool, user.id, ip, ua).await?;
    Ok(with_session(&cfg, &token, json!({ "user": user, "token": token })))
}

async fn login(State(pool): State<PgPool>, State(cfg): State<Config>, headers: HeaderMap, Json(i): Json<LoginIn>) -> ApiResult<Response> {
    let (ip, ua) = client_meta(&headers);
    let (token, user) = service::login(&pool, &i.email, &i.password, ip, ua).await?;
    Ok(with_session(&cfg, &token, json!({ "user": user, "token": token })))
}

async fn logout(State(pool): State<PgPool>, State(cfg): State<Config>, headers: HeaderMap) -> ApiResult<Response> {
    let value = sotun_core::secret::bearer(&headers).or_else(|| cookie_value(&headers, SESSION_COOKIE));
    if let Some(v) = value {
        service::logout(&pool, &v).await?;
    }
    let mut res = Json(json!({ "ok": true })).into_response();
    if let Ok(v) = HeaderValue::from_str(&clear_cookie(SESSION_COOKIE, cfg.secure_cookies())) {
        res.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(res)
}

async fn me(user: AuthUser) -> Json<AuthUser> {
    Json(user)
}

#[derive(Deserialize)]
struct TokenIn {
    name: String,
    tenant_id: Option<Uuid>,
    expires_in_days: Option<i64>,
}

async fn create_token(State(pool): State<PgPool>, user: AuthUser, Json(i): Json<TokenIn>) -> ApiResult<Json<Value>> {
    let (id, token) = service::create_api_token(&pool, user.user.id, &i.name, i.tenant_id, i.expires_in_days).await?;
    Ok(Json(json!({ "id": id, "token": token, "note": "shown once; store it now" })))
}

async fn list_tokens(State(pool): State<PgPool>, user: AuthUser) -> ApiResult<Json<Value>> {
    let rows: Vec<(Uuid, String, String, Option<Uuid>)> = sqlx::query_as(
        "select id, name, prefix, tenant_id from sotun.api_tokens where user_id = $1 and revoked_at is null order by created_at desc",
    )
    .bind(user.user.id)
    .fetch_all(&pool)
    .await?;
    let items: Vec<Value> = rows.into_iter().map(|(id, name, prefix, t)| json!({"id": id, "name": name, "prefix": prefix, "tenant_id": t})).collect();
    Ok(Json(json!({ "items": items })))
}

async fn revoke_token(State(pool): State<PgPool>, user: AuthUser, Path(id): Path<Uuid>) -> ApiResult<Json<Value>> {
    sqlx::query("update sotun.api_tokens set revoked_at = now() where id = $1 and user_id = $2")
        .bind(id)
        .bind(user.user.id)
        .execute(&pool)
        .await?;
    Ok(Json(json!({ "ok": true })))
}
