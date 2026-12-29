use axum::extract::{FromRef, FromRequestParts};
use axum::http::{Method, request::Parts};
use serde::Serialize;
use sotun_core::secret::{bearer, cookie_value, hash_secret, new_secret};
use sotun_core::{ApiError, Config};
use sotun_types::{CredentialKind, Error, Principal, Result};
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::password;

pub const SESSION_COOKIE: &str = "sotun_session";
pub const SESSION_DAYS: i64 = 30;
pub const API_TOKEN_PREFIX: &str = "stn_";

#[derive(Debug, Clone, Serialize)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub display_name: String,
    pub locale: String,
    pub is_operator: bool,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for User {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("id")?,
            email: row.try_get("email")?,
            display_name: row.try_get("display_name")?,
            locale: row.try_get("locale")?,
            is_operator: row.try_get("is_operator")?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthVia {
    Cookie,
    Bearer,
    ApiToken,
}

/// The authenticated caller of an HTTP request.
#[derive(Debug, Clone, Serialize)]
pub struct AuthUser {
    pub user: User,
    pub via: AuthVia,
    /// Set when an API token is pinned to one tenant.
    pub token_tenant: Option<Uuid>,
    /// Public id of the login session behind this request (`None` for API tokens); the same id
    /// [`list_sessions`] returns.
    #[serde(skip)]
    pub session: Option<String>,
    /// The credential is a read-only API token.
    #[serde(skip)]
    pub read_only: bool,
}

/// A session's public id: the hex of its stored hash, which cannot be turned back into the secret.
fn session_id(hash: &[u8]) -> String {
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

/// The user's live login sessions (their signed-in devices), most recently seen first.
pub async fn list_sessions(pool: &PgPool, user_id: Uuid) -> Result<Vec<serde_json::Value>> {
    type Row = (
        String,
        Option<String>,
        Option<String>,
        OffsetDateTime,
        OffsetDateTime,
        OffsetDateTime,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "select encode(id_hash, 'hex'), user_agent, ip, created_at, last_seen_at, expires_at
         from sotun.sessions where user_id = $1 and expires_at > now() order by last_seen_at desc",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    let fmt = |t: OffsetDateTime| {
        t.format(&time::format_description::well_known::Rfc3339)
            .ok()
    };
    Ok(rows
        .into_iter()
        .map(|(id, agent, ip, created, seen, exp)| serde_json::json!({ "id": id, "user_agent": agent, "ip": ip, "created_at": fmt(created), "last_seen_at": fmt(seen), "expires_at": fmt(exp) }))
        .collect())
}

/// Sign one of the user's devices out (`auth.session_not_found` when the session is not theirs).
pub async fn revoke_session(pool: &PgPool, user_id: Uuid, id: &str) -> Result<()> {
    let done = sqlx::query(
        "delete from sotun.sessions where user_id = $1 and encode(id_hash, 'hex') = $2",
    )
    .bind(user_id)
    .bind(id)
    .execute(pool)
    .await?;
    if done.rows_affected() == 0 {
        return Err(Error::not_found("auth.session_not_found"));
    }
    crate::cache::invalidate(pool);
    Ok(())
}

impl AuthUser {
    /// Principal without a tenant (tenancy adds tenant + roles). It carries the token's pin and
    /// the credential kind, and only a session keeps the operator flag: an operator's API token
    /// is an ordinary member-level credential.
    pub fn principal(&self) -> Principal {
        let credential = if self.via == AuthVia::ApiToken {
            CredentialKind::ApiToken
        } else {
            CredentialKind::Session
        };
        Principal {
            user_id: Some(self.user.id),
            tenant_id: None,
            roles: vec![],
            operator: self.user.is_operator && credential == CredentialKind::Session,
            pinned_tenant: self.token_tenant,
            credential,
            read_only: self.read_only,
        }
    }

    /// True when the credential is an API token pinned to one workspace.
    pub fn is_pinned_token(&self) -> bool {
        self.via == AuthVia::ApiToken && self.token_tenant.is_some()
    }
}

pub(crate) fn normalize_email(email: &str) -> Result<String> {
    let e = email.trim().to_lowercase();
    let ok = e.len() <= 254
        && e.split_once('@')
            .is_some_and(|(a, d)| !a.is_empty() && d.contains('.'));
    if !ok {
        return Err(Error::validation(vec![sotun_types::FieldError::new(
            "/email",
            "auth.invalid_email",
            "not a valid email address",
        )]));
    }
    Ok(e)
}

async fn hash_blocking(pw: String) -> Result<String> {
    let _permit = crate::limit::argon_permit().await?;
    tokio::task::spawn_blocking(move || password::hash(&pw))
        .await
        .map_err(|_| Error::internal())?
}

/// Create a user. Nobody becomes platform operator by signing up (that was a race and a
/// take-over risk on a fresh instance): grant it with `sotun operator grant <email>`.
pub async fn signup(pool: &PgPool, email: &str, pw: &str, display_name: &str) -> Result<User> {
    let email = normalize_email(email)?;
    password::validate(pw)?;
    let hash = hash_blocking(pw.to_string()).await?;
    let user = sqlx::query_as::<_, User>(
        "insert into sotun.users (id, email, display_name, password_hash, is_operator)
         values ($1, $2, $3, $4, false)
         returning id, email, display_name, locale, is_operator",
    )
    .bind(Uuid::now_v7())
    .bind(&email)
    .bind(display_name.trim())
    .bind(hash)
    .fetch_one(pool)
    .await
    .map_err(|e| {
        let e = Error::from(e);
        if e.code == "conflict.duplicate" {
            Error::conflict("auth.email_taken")
        } else {
            e
        }
    })?;
    Ok(user)
}

/// Check credentials and open a session. Returns the clear session value. An account with a second
/// step is refused here: use [`login_with_code`].
pub async fn login(
    pool: &PgPool,
    email: &str,
    pw: &str,
    ip: Option<String>,
    ua: Option<String>,
) -> Result<(String, User)> {
    login_with_code(pool, email, pw, None, ip, ua).await
}

/// [`login`] with the code of the second step, for accounts that turned it on.
pub async fn login_with_code(
    pool: &PgPool,
    email: &str,
    pw: &str,
    code: Option<&str>,
    ip: Option<String>,
    ua: Option<String>,
) -> Result<(String, User)> {
    let email = email.trim().to_lowercase();
    let row: Option<(Uuid, Option<String>, Option<OffsetDateTime>)> = sqlx::query_as(
        "select id, password_hash, disabled_at from sotun.users where lower(email) = $1",
    )
    .bind(&email)
    .fetch_optional(pool)
    .await?;
    let phc = row
        .as_ref()
        .and_then(|r| r.1.clone())
        .unwrap_or_else(|| password::dummy_hash().to_string());
    let pw2 = pw.to_string();
    let _permit = crate::limit::argon_permit().await?;
    let ok = tokio::task::spawn_blocking(move || password::verify(&pw2, &phc))
        .await
        .unwrap_or(false);
    let Some((user_id, Some(_), None)) = row.filter(|_| ok) else {
        return Err(Error::unauthorized().detail("wrong email or password"));
    };
    crate::totp::second_factor(pool, user_id, code).await?;
    let clear = open_session(pool, user_id, ip, ua).await?;
    let user = load_user(pool, user_id).await?;
    Ok((clear, user))
}

/// Set a new password without the old one (a workspace admin resets a member). Every login
/// session of the user ends; API tokens are separate credentials and are not touched.
pub async fn set_password(pool: &PgPool, user_id: Uuid, new: &str) -> Result<()> {
    password::validate(new)?;
    let hash = hash_blocking(new.to_string()).await?;
    let mut tx = pool.begin().await?;
    let n = sqlx::query(
        "update sotun.users set password_hash = $2 where id = $1 and disabled_at is null",
    )
    .bind(user_id)
    .bind(hash)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(Error::not_found("auth.user_not_found"));
    }
    sqlx::query("delete from sotun.sessions where user_id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// The `/current_password` field error of a wrong password.
pub(crate) fn wrong_password() -> Error {
    Error::validation(vec![sotun_types::FieldError::new(
        "/current_password",
        WRONG_PASSWORD_CODE,
        "the current password is not right",
    )])
}

/// Change the signed-in user's own name and e-mail; the current password is asked for.
pub async fn update_profile(
    pool: &PgPool,
    user_id: Uuid,
    email: &str,
    display_name: &str,
    current: &str,
) -> Result<()> {
    let email = normalize_email(email)?;
    let name = display_name.trim();
    if name.is_empty() {
        return Err(Error::validation(vec![sotun_types::FieldError::new(
            "/display_name",
            "auth.name_required",
            "give your name",
        )]));
    }
    if confirm_password(pool, user_id, current).await? != Some(true) {
        return Err(wrong_password());
    }
    let done = sqlx::query("update sotun.users set email = $2, display_name = $3 where id = $1")
        .bind(user_id)
        .bind(&email)
        .bind(name)
        .execute(pool)
        .await;
    if let Err(e) = done {
        let e = Error::from(e);
        return Err(if e.code == "conflict.duplicate" {
            Error::conflict("auth.email_taken")
        } else {
            e
        });
    }
    crate::cache::invalidate(pool);
    Ok(())
}

/// Check the password of a signed-in user again; `None` for an account that has none (email code or
/// Google sign-in).
pub(crate) async fn confirm_password(
    pool: &PgPool,
    user_id: Uuid,
    current: &str,
) -> Result<Option<bool>> {
    let phc: Option<String> = sqlx::query_scalar(
        "select password_hash from sotun.users where id = $1 and disabled_at is null",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?
    .flatten();
    let Some(phc) = phc else { return Ok(None) };
    let current = current.to_string();
    let _permit = crate::limit::argon_permit().await?;
    Ok(Some(
        tokio::task::spawn_blocking(move || password::verify(&current, &phc))
            .await
            .unwrap_or(false),
    ))
}

/// Change the password of a signed-in user. The current password is checked again; every other
/// login session of the user ends (`keep` is the public session id of the caller's own, which
/// stays). API tokens are separate credentials and are not touched.
pub async fn change_password(
    pool: &PgPool,
    user_id: Uuid,
    current: &str,
    new: &str,
    keep: Option<&str>,
) -> Result<()> {
    password::validate(new)?;
    if confirm_password(pool, user_id, current).await? != Some(true) {
        return Err(wrong_password());
    }
    let hash = hash_blocking(new.to_string()).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("update sotun.users set password_hash = $2 where id = $1")
        .bind(user_id)
        .bind(hash)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "delete from sotun.sessions where user_id = $1 and encode(id_hash, 'hex') is distinct from $2",
    )
    .bind(user_id)
    .bind(keep)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    crate::cache::invalidate(pool);
    Ok(())
}

/// Field error code of a wrong current password in [`change_password`].
pub const WRONG_PASSWORD_CODE: &str = "auth.wrong_password";

pub async fn open_session(
    pool: &PgPool,
    user_id: Uuid,
    ip: Option<String>,
    ua: Option<String>,
) -> Result<String> {
    let (clear, hash) = new_secret();
    sqlx::query("insert into sotun.sessions (id_hash, user_id, expires_at, ip, user_agent) values ($1, $2, $3, $4, $5)")
        .bind(&hash[..])
        .bind(user_id)
        .bind(OffsetDateTime::now_utc() + Duration::days(SESSION_DAYS))
        .bind(ip)
        .bind(ua)
        .execute(pool)
        .await?;
    Ok(clear)
}

/// Swap a live session for a new one (rotation): the old value stops working, the new one gets a
/// fresh `SESSION_DAYS` lifetime. A mobile client calls this before expiry so it never re-asks
/// for the password. An expired or unknown session cannot be refreshed.
pub async fn refresh_session(
    pool: &PgPool,
    old_value: &str,
    ip: Option<String>,
    ua: Option<String>,
) -> Result<(String, User)> {
    let Some(old) = hash_secret(old_value) else {
        return Err(Error::unauthorized().detail("invalid session"));
    };
    let mut tx = pool.begin().await?;
    let uid: Option<Uuid> = sqlx::query_scalar(
        "delete from sotun.sessions s using sotun.users u
         where s.id_hash = $1 and s.expires_at > now() and u.id = s.user_id and u.disabled_at is null
         returning s.user_id",
    )
    .bind(&old[..])
    .fetch_optional(&mut *tx)
    .await?;
    let Some(user_id) = uid else {
        return Err(Error::unauthorized().detail("session expired or unknown"));
    };
    let (clear, hash) = new_secret();
    sqlx::query("insert into sotun.sessions (id_hash, user_id, expires_at, ip, user_agent) values ($1, $2, $3, $4, $5)")
        .bind(&hash[..])
        .bind(user_id)
        .bind(OffsetDateTime::now_utc() + Duration::days(SESSION_DAYS))
        .bind(ip)
        .bind(ua)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    crate::cache::invalidate(pool);
    let user = load_user(pool, user_id).await?;
    Ok((clear, user))
}

/// Self-service account deletion (Play / GDPR). The password is re-checked. The user row is kept
/// but anonymised and disabled, so `created_by` references in workspace data stay valid while no
/// personal data remains in the identity tables; sessions, API tokens and memberships are removed.
pub async fn delete_account(
    pool: &PgPool,
    user_id: Uuid,
    pw: &str,
    code: Option<&str>,
) -> Result<()> {
    let row: Option<(Option<String>, bool, String)> = sqlx::query_as(
        "select password_hash, is_operator, lower(email) from sotun.users where id = $1 and disabled_at is null",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    let Some((phc, is_operator, email)) = row else {
        return Err(Error::not_found("auth.user_not_found"));
    };
    if is_operator {
        return Err(Error::forbidden("auth.operator_cannot_delete"));
    }
    let ok = match phc {
        Some(phc) => {
            let pw = pw.to_string();
            let _permit = crate::limit::argon_permit().await?;
            tokio::task::spawn_blocking(move || password::verify(&pw, &phc))
                .await
                .unwrap_or(false)
        }
        // passwordless account (email-code / Google sign-in): a fresh emailed code confirms
        None => {
            let Some(code) = code.filter(|c| !c.trim().is_empty()) else {
                return Err(Error::validation(vec![sotun_types::FieldError::new(
                    "/code",
                    "auth.code_required",
                    "enter the code we emailed you",
                )]));
            };
            crate::codes::consume(pool, &email, code).await?;
            true
        }
    };
    if !ok {
        return Err(Error::validation(vec![sotun_types::FieldError::new(
            "/password",
            WRONG_PASSWORD_CODE,
            "the password is not right",
        )]));
    }
    let mut tx = pool.begin().await?;
    sqlx::query(
        "update sotun.users set email = 'deleted-' || id::text || '@deleted.invalid', display_name = '',
         password_hash = null, disabled_at = now(), updated_at = now() where id = $1",
    )
    .bind(user_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("delete from sotun.sessions where user_id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("delete from sotun.user_totp where user_id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("delete from sotun.api_tokens where user_id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("delete from sotun.memberships where user_id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    crate::cache::invalidate(pool);
    Ok(())
}

pub async fn logout(pool: &PgPool, session_value: &str) -> Result<()> {
    if let Some(h) = hash_secret(session_value) {
        sqlx::query("delete from sotun.sessions where id_hash = $1")
            .bind(&h[..])
            .execute(pool)
            .await?;
        crate::cache::invalidate(pool);
    }
    Ok(())
}

pub async fn load_user(pool: &PgPool, id: Uuid) -> Result<User> {
    Ok(sqlx::query_as::<_, User>(
        "select id, email, display_name, locale, is_operator from sotun.users where id = $1 and disabled_at is null",
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

/// Lifetime of an API token when the caller gives none (SEC-13e).
pub const TOKEN_DEFAULT_DAYS: i64 = 90;
/// Longest lifetime an API token can be given.
pub const TOKEN_MAX_DAYS: i64 = 365;

/// Create an API token; returns `(id, clear "stn_..." value)`. The value is shown once.
/// A token never lives forever: `None` means [`TOKEN_DEFAULT_DAYS`], more than
/// [`TOKEN_MAX_DAYS`] (or less than 1) is refused. Every caller (REST, CLI) goes through here.
pub async fn create_api_token(
    pool: &PgPool,
    user_id: Uuid,
    name: &str,
    tenant_id: Option<Uuid>,
    days: Option<i64>,
) -> Result<(Uuid, String)> {
    create_api_token_scoped(pool, user_id, name, tenant_id, days, false).await
}

/// [`create_api_token`] that can also make a read-only token.
pub async fn create_api_token_scoped(
    pool: &PgPool,
    user_id: Uuid,
    name: &str,
    tenant_id: Option<Uuid>,
    days: Option<i64>,
    read_only: bool,
) -> Result<(Uuid, String)> {
    let days = days.unwrap_or(TOKEN_DEFAULT_DAYS);
    if !(1..=TOKEN_MAX_DAYS).contains(&days) {
        return Err(Error::validation(vec![sotun_types::FieldError::new(
            "/expires_in_days",
            "auth.token_days_range",
            format!("1 to {TOKEN_MAX_DAYS} days, or leave it out for {TOKEN_DEFAULT_DAYS} days"),
        )]));
    }
    let (clear, hash) = new_secret();
    let id = Uuid::now_v7();
    sqlx::query(
        "insert into sotun.api_tokens (id, user_id, tenant_id, name, token_hash, prefix, expires_at, read_only) values ($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(id)
    .bind(user_id)
    .bind(tenant_id)
    .bind(name.trim())
    .bind(&hash[..])
    .bind(&clear[..6])
    .bind(OffsetDateTime::now_utc() + Duration::days(days))
    .bind(read_only)
    .execute(pool)
    .await?;
    Ok((id, format!("{API_TOKEN_PREFIX}{clear}")))
}

/// Active (not revoked) API tokens of a user, newest first. Never contains the secret.
pub async fn list_api_tokens(pool: &PgPool, user_id: Uuid) -> Result<Vec<serde_json::Value>> {
    type Row = (
        Uuid,
        String,
        String,
        Option<Uuid>,
        OffsetDateTime,
        Option<OffsetDateTime>,
        Option<OffsetDateTime>,
        bool,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "select id, name, prefix, tenant_id, created_at, last_used_at, expires_at, read_only from sotun.api_tokens where user_id = $1 and revoked_at is null order by created_at desc",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    let fmt = |t: Option<OffsetDateTime>| {
        t.and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
    };
    Ok(rows
        .into_iter()
        .map(|(id, name, prefix, t, created, used, exp, read_only)| serde_json::json!({ "read_only": read_only, "id": id, "name": name, "prefix": prefix, "tenant_id": t, "created_at": fmt(Some(created)), "last_used_at": fmt(used), "expires_at": fmt(exp) }))
        .collect())
}

/// Revoke one of the user's API tokens (`auth.token_not_found` when it is not theirs or already revoked).
pub async fn revoke_api_token(pool: &PgPool, user_id: Uuid, id: Uuid) -> Result<()> {
    let done = sqlx::query("update sotun.api_tokens set revoked_at = now() where id = $1 and user_id = $2 and revoked_at is null")
        .bind(id)
        .bind(user_id)
        .execute(pool)
        .await?;
    if done.rows_affected() == 0 {
        return Err(Error::not_found("auth.token_not_found"));
    }
    crate::cache::invalidate(pool);
    Ok(())
}

/// Active user by email (case-insensitive); used by operator tooling (`sotun token ... --user`).
pub async fn user_by_email(pool: &PgPool, email: &str) -> Result<User> {
    let id: Option<(Uuid,)> = sqlx::query_as(
        "select id from sotun.users where lower(email) = $1 and disabled_at is null",
    )
    .bind(email.trim().to_lowercase())
    .fetch_optional(pool)
    .await?;
    let (id,) = id.ok_or_else(|| Error::not_found("auth.user_not_found"))?;
    load_user(pool, id).await
}

/// Grant or revoke the platform-operator flag (operator tooling only: `sotun operator ...`).
/// Returns the user. Revoking the last operator is allowed (an instance may run without one).
pub async fn set_operator(pool: &PgPool, email: &str, on: bool) -> Result<User> {
    let u = user_by_email(pool, email).await?;
    sqlx::query("update sotun.users set is_operator = $2 where id = $1")
        .bind(u.id)
        .bind(on)
        .execute(pool)
        .await?;
    crate::cache::invalidate(pool);
    load_user(pool, u.id).await
}

/// Platform operators (active users), by email.
pub async fn list_operators(pool: &PgPool) -> Result<Vec<User>> {
    Ok(sqlx::query_as::<_, User>(
        "select id, email, display_name, locale, is_operator from sotun.users where is_operator and disabled_at is null order by email",
    )
    .fetch_all(pool)
    .await?)
}

type CredRow = (
    Uuid,
    String,
    String,
    String,
    bool,
    Option<Uuid>,
    Option<OffsetDateTime>,
    bool,
);

/// Look up a credential value (already stripped of the `stn_` prefix for API tokens).
///
/// One statement finds the credential and its (active) user; answers are cached for a few
/// seconds under the rules of [`crate::cache`].
async fn lookup(pool: &PgPool, value: &str, via: AuthVia) -> Result<AuthUser> {
    let hash = hash_secret(value).ok_or_else(Error::unauthorized)?;
    let token = via == AuthVia::ApiToken;
    let cache = crate::cache::for_pool(pool);
    if let Some(e) = cache.as_ref().and_then(|c| c.get_cred(token, &hash)) {
        return Ok(AuthUser {
            session: (!token).then(|| session_id(&hash)),
            user: e.user,
            via,
            token_tenant: e.token_tenant,
            read_only: e.read_only,
        });
    }
    let generation = cache.as_ref().map(|c| c.generation());
    // `last_used_at` / `last_seen_at` are refreshed at most every five minutes: a write per
    // request would turn every authenticated call into a row update (and a hot row).
    let sql = if token {
        "with t as (
             select id, user_id, tenant_id, expires_at, read_only from sotun.api_tokens
             where token_hash = $1 and revoked_at is null and (expires_at is null or expires_at > now())
         ), u as (
             update sotun.api_tokens set last_used_at = now()
             where id in (select id from t)
               and (last_used_at is null or last_used_at < now() - interval '5 minutes')
         )
         select us.id, us.email, us.display_name, us.locale, us.is_operator, t.tenant_id, t.expires_at, t.read_only
         from t join sotun.users us on us.id = t.user_id and us.disabled_at is null"
    } else {
        "with s as (
             select id_hash, user_id, expires_at from sotun.sessions where id_hash = $1 and expires_at > now()
         ), u as (
             update sotun.sessions set last_seen_at = now()
             where id_hash in (select id_hash from s)
               and last_seen_at < now() - interval '5 minutes'
         )
         select us.id, us.email, us.display_name, us.locale, us.is_operator, null::uuid, s.expires_at, false
         from s join sotun.users us on us.id = s.user_id and us.disabled_at is null"
    };
    let (id, email, display_name, locale, is_operator, token_tenant, expires_at, read_only): CredRow =
        sqlx::query_as(sql)
            .bind(&hash[..])
            .fetch_optional(pool)
            .await?
            .ok_or_else(Error::unauthorized)?;
    let user = User {
        id,
        email,
        display_name,
        locale,
        is_operator,
    };
    if let (Some(c), Some(g)) = (&cache, generation) {
        c.put_cred(
            g,
            token,
            hash,
            crate::cache::CredEntry {
                user: user.clone(),
                token_tenant,
                expires_at,
                read_only,
            },
        );
    }
    Ok(AuthUser {
        session: (!token).then(|| session_id(&hash)),
        user,
        via,
        token_tenant,
        read_only,
    })
}

/// Resolve a bearer value (`stn_...` API token or session value) outside an HTTP request: used by
/// the MCP stdio door and the CLI. Same rules as HTTP: revoked or expired tokens are 401.
pub async fn resolve_bearer(pool: &PgPool, token: &str) -> Result<AuthUser> {
    let token = token.trim();
    match token.strip_prefix(API_TOKEN_PREFIX) {
        Some(v) => lookup(pool, v, AuthVia::ApiToken).await,
        None => lookup(pool, token, AuthVia::Bearer).await,
    }
}

/// `/api/v1/cap/{id}` or `/api/v1/t/{slug}/cap/{id}`; a workspace that is itself called `cap` is not one.
fn is_capability_call(path: &str) -> bool {
    let rest = path.strip_prefix("/api/v1/").unwrap_or_default();
    let mut seg = rest.split('/');
    match seg.next() {
        Some("cap") => true,
        Some("t") => seg.nth(1) == Some("cap"),
        _ => false,
    }
}

/// Resolve the caller from headers; `Ok(None)` when no credential was sent.
pub async fn resolve(pool: &PgPool, parts: &Parts) -> Result<Option<AuthUser>> {
    let (value, via) = match bearer(&parts.headers) {
        Some(t) if t.starts_with(API_TOKEN_PREFIX) => {
            (t[API_TOKEN_PREFIX.len()..].to_string(), AuthVia::ApiToken)
        }
        Some(t) => (t, AuthVia::Bearer),
        None => match cookie_value(&parts.headers, SESSION_COOKIE) {
            Some(c) => (c, AuthVia::Cookie),
            None => return Ok(None),
        },
    };
    if via == AuthVia::Cookie
        && !matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS)
        && parts.headers.get("x-sotun").is_none()
    {
        // Checked before the lookup so a forged cross-site request does not even touch the session row.
        return Err(Error::forbidden("auth.csrf")
            .detail("cookie-authenticated writes must send the X-Sotun header"));
    }
    let user = lookup(pool, &value, via).await?;
    // Capability calls are judged by the kernel (queries pass); every other write is refused here.
    if user.read_only
        && !matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS)
        && !is_capability_call(parts.uri.path())
    {
        return Err(Error::forbidden("auth.token_read_only").detail("this API token can only read"));
    }
    Ok(Some(user))
}

impl<S> FromRequestParts<S> for AuthUser
where
    S: Send + Sync,
    PgPool: FromRef<S>,
{
    type Rejection = ApiError;
    async fn from_request_parts(
        parts: &mut Parts,
        state: &S,
    ) -> std::result::Result<Self, Self::Rejection> {
        if let Some(u) = parts.extensions.get::<AuthUser>() {
            return Ok(u.clone());
        }
        let pool = PgPool::from_ref(state);
        let u = resolve(&pool, parts)
            .await?
            .ok_or_else(Error::unauthorized)?;
        parts.extensions.insert(u.clone());
        Ok(u)
    }
}

/// Optional caller: `MaybeUser(None)` when no credential was sent; a bad credential is still 401.
pub struct MaybeUser(pub Option<AuthUser>);

impl<S> FromRequestParts<S> for MaybeUser
where
    S: Send + Sync,
    PgPool: FromRef<S>,
{
    type Rejection = ApiError;
    async fn from_request_parts(
        parts: &mut Parts,
        state: &S,
    ) -> std::result::Result<Self, Self::Rejection> {
        let pool = PgPool::from_ref(state);
        Ok(MaybeUser(resolve(&pool, parts).await?))
    }
}

/// Is `Secure` needed on cookies for this config?
pub fn secure(cfg: &Config) -> bool {
    cfg.secure_cookies()
}

#[cfg(test)]
mod tests {
    use super::is_capability_call;

    #[test]
    fn only_the_capability_routes_are_capability_calls() {
        assert!(is_capability_call("/api/v1/cap/sotun.audit.list"));
        assert!(is_capability_call("/api/v1/t/acme/cap/sotun.audit.list"));
        assert!(!is_capability_call("/api/v1/t/cap/members"));
        assert!(!is_capability_call("/api/v1/tenants"));
        assert!(!is_capability_call("/files/cap/x"));
    }
}
