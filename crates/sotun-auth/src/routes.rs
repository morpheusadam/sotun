use axum::Router;
use axum::extract::{FromRef, Path, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde::Deserialize;
use serde_json::{Value, json};
use sotun_core::secret::{clear_cookie, cookie_value, set_cookie};
use sotun_core::{ApiResult, Config, Json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::limit::{self, ClientIp};
use crate::lockout;
use crate::service::{self, AuthUser, AuthVia, SESSION_COOKIE, SESSION_DAYS};
use crate::totp;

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
        .route("/api/v1/auth/code/request", post(code_request))
        .route("/api/v1/auth/code/verify", post(code_verify))
        .route("/api/v1/auth/google", post(google_sign_in))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/refresh", post(refresh))
        .route("/api/v1/auth/account/delete", post(delete_account))
        .route("/api/v1/auth/me", get(me).patch(update_me))
        .route("/api/v1/auth/password", post(change_password))
        .route("/api/v1/auth/totp", get(totp_status))
        .route("/api/v1/auth/totp/setup", post(totp_setup))
        .route("/api/v1/auth/totp/enable", post(totp_enable))
        .route("/api/v1/auth/totp/disable", post(totp_disable))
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
    /// Second step, when the account has one: app code or recovery code.
    #[serde(default)]
    totp: Option<String>,
}

fn user_agent(h: &HeaderMap) -> Option<String> {
    h.get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(300).collect())
}

fn with_session(cfg: &Config, token: &str, body: Value) -> Response {
    let mut res = Json(body).into_response();
    if let Ok(v) = HeaderValue::from_str(&set_cookie(
        SESSION_COOKIE,
        token,
        SESSION_DAYS * 86400,
        cfg.secure_cookies(),
    )) {
        res.headers_mut().insert(header::SET_COOKIE, v);
    }
    res
}

async fn signup(
    State(pool): State<PgPool>,
    State(cfg): State<Config>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Json(i): Json<SignupIn>,
) -> ApiResult<Response> {
    crate::signup_policy::SignupPolicy::from_env().check(&i.email)?;
    limit::signup_guard(ip.as_deref())?;
    let user = service::signup(&pool, &i.email, &i.password, &i.display_name).await?;
    let token = service::open_session(&pool, user.id, ip, user_agent(&headers)).await?;
    Ok(with_session(
        &cfg,
        &token,
        json!({ "user": user, "token": token }),
    ))
}

async fn login(
    State(pool): State<PgPool>,
    State(cfg): State<Config>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Json(i): Json<LoginIn>,
) -> ApiResult<Response> {
    // Reserve a slot before the password is verified, so parallel guesses cannot overshoot the
    // limit; a wrong password keeps it, a right one gives it back.
    let attempt = limit::login_begin_shared(&pool, &i.email, ip.as_deref()).await?;
    let (token, user) = match service::login_with_code(
        &pool,
        &i.email,
        &i.password,
        i.totp.as_deref(),
        ip.clone(),
        user_agent(&headers),
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            if e.status != 401 || e.code == totp::REQUIRED_CODE {
                attempt.release(); // not a wrong guess (bad input, server trouble, second step due)
            }
            return Err(e.into());
        }
    };
    let lock_key = attempt.key().to_string();
    attempt.success();
    lockout::clear(&pool, &lock_key).await;
    Ok(with_session(
        &cfg,
        &token,
        json!({ "user": user, "token": token }),
    ))
}

async fn logout(
    State(pool): State<PgPool>,
    State(cfg): State<Config>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let value =
        sotun_core::secret::bearer(&headers).or_else(|| cookie_value(&headers, SESSION_COOKIE));
    if let Some(v) = value {
        service::logout(&pool, &v).await?;
    }
    let mut res = Json(json!({ "ok": true })).into_response();
    if let Ok(v) = HeaderValue::from_str(&clear_cookie(SESSION_COOKIE, cfg.secure_cookies())) {
        res.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(res)
}

#[derive(Deserialize)]
struct DeleteAccountIn {
    #[serde(default)]
    password: String,
    /// Passwordless accounts confirm with a fresh e-mail one-time code.
    #[serde(default)]
    code: Option<String>,
}
/// Mobile token rotation: Bearer in, new token out (the old one is dead at once).
async fn refresh(
    State(pool): State<PgPool>,
    State(cfg): State<Config>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let value = sotun_core::secret::bearer(&headers)
        .or_else(|| cookie_value(&headers, SESSION_COOKIE))
        .ok_or_else(|| sotun_types::Error::unauthorized().detail("no session"))?;
    let (token, user) = service::refresh_session(&pool, &value, ip, user_agent(&headers)).await?;
    Ok(with_session(
        &cfg,
        &token,
        json!({ "user": user, "token": token }),
    ))
}
/// Plain REST like change_password (the password must stay out of capability records).
async fn delete_account(
    State(pool): State<PgPool>,
    State(cfg): State<Config>,
    ClientIp(ip): ClientIp,
    user: AuthUser,
    Json(i): Json<DeleteAccountIn>,
) -> ApiResult<Response> {
    require_session(&user)?;
    let attempt = limit::login_begin_shared(&pool, &user.user.email, ip.as_deref()).await?;
    match service::delete_account(&pool, user.user.id, &i.password, i.code.as_deref()).await {
        Ok(()) => attempt.success(),
        Err(e) => {
            let guess = e
                .errors
                .iter()
                .any(|f| f.code == service::WRONG_PASSWORD_CODE);
            if !guess {
                attempt.release();
            }
            return Err(e.into());
        }
    }
    let mut res = Json(json!({ "ok": true })).into_response();
    if let Ok(v) = HeaderValue::from_str(&clear_cookie(SESSION_COOKIE, cfg.secure_cookies())) {
        res.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(res)
}
/// The signed-in user plus their active tenant memberships (), so a client can pick the right area (admin, driver, customer) after login.
async fn me(State(pool): State<PgPool>, user: AuthUser) -> ApiResult<Json<Value>> {
    let mut tx = sotun_db::begin_scoped(&pool, Some(user.user.id), None).await?;
    let rows: Vec<(Uuid, String, String, Vec<String>)> = sqlx::query_as(
        "select t.id, t.slug, t.name, m.roles from sotun.memberships m join sotun.tenants t on t.id = m.tenant_id
         where m.user_id = sotun.uid() and m.disabled_at is null order by t.name",
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    let mut v = serde_json::to_value(&user).unwrap_or(Value::Null);
    v["memberships"] = Value::Array(
        rows.into_iter()
            .map(|(id, slug, name, roles)| json!({"tenant_id": id, "slug": slug, "name": name, "roles": roles}))
            .collect(),
    );
    // what this server can do, so a client only shows what works
    v["features"] = json!(["profile", "token_read_only"]);
    Ok(Json(v))
}

#[derive(Deserialize)]
struct ProfileIn {
    email: String,
    display_name: String,
    current_password: String,
}

/// Own name and e-mail. Like the password change: a login session only, limited like sign-in.
async fn update_me(
    State(pool): State<PgPool>,
    ClientIp(ip): ClientIp,
    user: AuthUser,
    Json(i): Json<ProfileIn>,
) -> ApiResult<Json<Value>> {
    require_session(&user)?;
    let attempt = limit::login_begin_shared(&pool, &user.user.email, ip.as_deref()).await?;
    let done = service::update_profile(
        &pool,
        user.user.id,
        &i.email,
        &i.display_name,
        &i.current_password,
    )
    .await;
    match done {
        Ok(()) => attempt.success(),
        Err(e) => {
            // only a wrong current password counts as a failed guess
            if !e
                .errors
                .iter()
                .any(|f| f.code == service::WRONG_PASSWORD_CODE)
            {
                attempt.release();
            }
            return Err(e.into());
        }
    }
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct PasswordIn {
    current_password: String,
    new_password: String,
}

/// Plain REST on purpose, not a capability: passwords must never reach idempotency records,
/// audit input or agent transcripts. Needs a login session and is limited like sign-in, so a
/// stolen session cannot be used to guess the password.
async fn change_password(
    State(pool): State<PgPool>,
    ClientIp(ip): ClientIp,
    user: AuthUser,
    Json(i): Json<PasswordIn>,
) -> ApiResult<Json<Value>> {
    require_session(&user)?;
    let attempt = limit::login_begin_shared(&pool, &user.user.email, ip.as_deref()).await?;
    match service::change_password(
        &pool,
        user.user.id,
        &i.current_password,
        &i.new_password,
        user.session.as_deref(),
    )
    .await
    {
        Ok(()) => attempt.success(),
        Err(e) => {
            // only a wrong current password counts as a failed guess
            let guess = e
                .errors
                .iter()
                .any(|f| f.code == service::WRONG_PASSWORD_CODE);
            if !guess {
                attempt.release();
            }
            return Err(e.into());
        }
    }
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct TokenIn {
    name: String,
    tenant_id: Option<Uuid>,
    expires_in_days: Option<i64>,
    #[serde(default)]
    read_only: bool,
}

/// Token management needs a real login (session): an API token must not mint, widen or revoke
/// tokens, or a token pinned to one workspace could create an unpinned one.
fn require_session(user: &AuthUser) -> sotun_types::Result<()> {
    if user.via == AuthVia::ApiToken {
        return Err(sotun_types::Error::forbidden("auth.session_required").detail("manage API tokens with a login session, not with an API token; run `sotun login` first"));
    }
    Ok(())
}

async fn create_token(
    State(pool): State<PgPool>,
    user: AuthUser,
    Json(i): Json<TokenIn>,
) -> ApiResult<Json<Value>> {
    require_session(&user)?;
    if i.name.trim().is_empty() {
        return Err(
            sotun_types::Error::validation(vec![sotun_types::FieldError::new(
                "/name",
                "auth.token_name_required",
                "give the token a name",
            )])
            .into(),
        );
    }
    // A token never lives forever: the service gives no value 90 days and refuses more than a year.
    let (id, token) = service::create_api_token_scoped(
        &pool,
        user.user.id,
        &i.name,
        i.tenant_id,
        i.expires_in_days,
        i.read_only,
    )
    .await?;
    Ok(Json(
        json!({ "id": id, "token": token, "note": "shown once; store it now" }),
    ))
}

async fn list_tokens(State(pool): State<PgPool>, user: AuthUser) -> ApiResult<Json<Value>> {
    require_session(&user)?;
    Ok(Json(
        json!({ "items": service::list_api_tokens(&pool, user.user.id).await? }),
    ))
}
async fn revoke_token(
    State(pool): State<PgPool>,
    user: AuthUser,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    require_session(&user)?;
    service::revoke_api_token(&pool, user.user.id, id).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct CodeReqIn {
    email: String,
}

#[derive(Deserialize)]
struct CodeVerifyIn {
    email: String,
    code: String,
    #[serde(default)]
    totp: Option<String>,
}

async fn code_request(
    State(pool): State<PgPool>,
    ClientIp(ip): ClientIp,
    Json(i): Json<CodeReqIn>,
) -> ApiResult<Json<Value>> {
    limit::code_guard(ip.as_deref())?;
    let app = std::env::var("SOTUN_APP_NAME").unwrap_or_else(|_| "Sotun".into());
    crate::codes::request(&pool, &i.email, &app).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn code_verify(
    State(pool): State<PgPool>,
    State(cfg): State<Config>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Json(i): Json<CodeVerifyIn>,
) -> ApiResult<Response> {
    // wrong guesses count against the shared per-address login limiter
    let attempt = limit::login_begin_shared(&pool, &i.email, ip.as_deref()).await?;
    let (token, user) = match crate::codes::verify(
        &pool,
        &i.email,
        &i.code,
        i.totp.as_deref(),
        ip.clone(),
        user_agent(&headers),
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            if e.status != 401 || e.code == totp::REQUIRED_CODE {
                attempt.release();
            }
            return Err(e.into());
        }
    };
    attempt.success();
    Ok(with_session(
        &cfg,
        &token,
        json!({ "user": user, "token": token }),
    ))
}

#[derive(Deserialize)]
struct GoogleIn {
    id_token: String,
    #[serde(default)]
    totp: Option<String>,
}

async fn google_sign_in(
    State(pool): State<PgPool>,
    State(cfg): State<Config>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Json(i): Json<GoogleIn>,
) -> ApiResult<Response> {
    limit::code_guard(ip.as_deref())?;
    let (token, user) = crate::google::sign_in(
        &pool,
        &i.id_token,
        i.totp.as_deref(),
        ip,
        user_agent(&headers),
    )
    .await?;
    Ok(with_session(
        &cfg,
        &token,
        json!({ "user": user, "token": token }),
    ))
}

#[derive(Deserialize)]
struct TotpIn {
    #[serde(default)]
    current_password: String,
    #[serde(default)]
    code: String,
}

/// Is this a wrong guess of the password or of the code (it then counts like a failed sign-in)?
fn is_guess(e: &sotun_types::Error) -> bool {
    e.code == totp::WRONG_CODE
        || e.errors
            .iter()
            .any(|f| f.code == service::WRONG_PASSWORD_CODE)
}

/// Inside a session a wrong code is a field error: a 401 would tell the client its login ended.
fn as_field(e: sotun_types::Error) -> sotun_types::Error {
    if e.code != totp::WRONG_CODE && e.code != totp::REQUIRED_CODE {
        return e;
    }
    sotun_types::Error::validation(vec![sotun_types::FieldError::new(
        "/code",
        totp::WRONG_CODE,
        "wrong or already used code",
    )])
}

async fn totp_status(State(pool): State<PgPool>, user: AuthUser) -> ApiResult<Json<Value>> {
    require_session(&user)?;
    let (enabled, left) = totp::status(&pool, user.user.id).await?;
    Ok(Json(json!({ "enabled": enabled, "recovery_left": left })))
}

/// The password is asked again: with a stolen session alone nobody can lock the owner out. An
/// account without a password (email code, Google) has nothing to ask for.
async fn totp_setup(
    State(pool): State<PgPool>,
    ClientIp(ip): ClientIp,
    user: AuthUser,
    Json(i): Json<TotpIn>,
) -> ApiResult<Json<Value>> {
    require_session(&user)?;
    let attempt = limit::login_begin_shared(&pool, &user.user.email, ip.as_deref()).await?;
    if service::confirm_password(&pool, user.user.id, &i.current_password).await? == Some(false) {
        return Err(service::wrong_password().into());
    }
    attempt.release();
    let app = std::env::var("SOTUN_APP_NAME").unwrap_or_else(|_| "Sotun".into());
    let (secret, link) = totp::setup(&pool, user.user.id, &user.user.email, &app).await?;
    Ok(Json(json!({ "secret": secret, "otpauth_url": link })))
}

async fn totp_enable(
    State(pool): State<PgPool>,
    ClientIp(ip): ClientIp,
    user: AuthUser,
    Json(i): Json<TotpIn>,
) -> ApiResult<Json<Value>> {
    require_session(&user)?;
    let attempt = limit::login_begin_shared(&pool, &user.user.email, ip.as_deref()).await?;
    let done = totp::enable(&pool, user.user.id, &i.code).await;
    if !done.as_ref().is_err_and(is_guess) {
        attempt.release();
    }
    Ok(Json(json!({ "recovery_codes": done.map_err(as_field)? })))
}

async fn totp_disable(
    State(pool): State<PgPool>,
    ClientIp(ip): ClientIp,
    user: AuthUser,
    Json(i): Json<TotpIn>,
) -> ApiResult<Json<Value>> {
    require_session(&user)?;
    let attempt = limit::login_begin_shared(&pool, &user.user.email, ip.as_deref()).await?;
    let done = async {
        if service::confirm_password(&pool, user.user.id, &i.current_password).await? == Some(false)
        {
            return Err(service::wrong_password());
        }
        totp::second_factor(&pool, user.user.id, Some(&i.code)).await?;
        totp::disable(&pool, user.user.id).await
    }
    .await;
    if !done.as_ref().is_err_and(is_guess) {
        attempt.release();
    }
    done.map_err(as_field)?;
    Ok(Json(json!({ "ok": true })))
}
