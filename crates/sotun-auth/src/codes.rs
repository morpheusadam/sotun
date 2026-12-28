//! Email one-time codes: passwordless sign-in (D-EMAIL-CODE, DP App item 11).
//!
//! `request` mails a 6-digit code (valid 10 min, one live code per address, resend after 30 s,
//! hourly cap per client address). `verify` accepts it at most 5 times; a right code opens a session,
//! creating the account (without a password) when the sign-up policy allows it. Delivery is a hook
//! the host registers with [`set_mailer`]; with none registered the request fails with 503.
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use sotun_core::secret::sha256;
use sotun_types::{Error, Result};
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::service::{self, User};

const TTL_MIN: i64 = 10;
const RESEND_SECS: i64 = 30;
const MAX_ATTEMPTS: i32 = 5;

pub type MailFuture = Pin<Box<dyn Future<Output = Result<()>> + Send>>;
/// `(address, subject, body)` -> delivery.
pub type Mailer = Arc<dyn Fn(String, String, String) -> MailFuture + Send + Sync>;

static MAILER: OnceLock<Mailer> = OnceLock::new();

/// Register how codes are mailed (first call wins).
pub fn set_mailer(m: Mailer) {
    let _ = MAILER.set(m);
}

pub fn mailer_ready() -> bool {
    MAILER.get().is_some()
}

fn hash(email: &str, code: &str) -> [u8; 32] {
    sha256(format!("sotun-code:{email}:{code}").as_bytes())
}

fn new_code() -> String {
    let mut b = [0u8; 4];
    rand::fill(&mut b[..]);
    format!("{:06}", u32::from_le_bytes(b) % 1_000_000)
}

/// Create a code for `email` and mail it. Always `Ok` for a well-formed address (no account probing).
pub async fn request(pool: &PgPool, email: &str, app_name: &str) -> Result<()> {
    let email = service::normalize_email(email)?;
    let Some(mailer) = MAILER.get() else {
        return Err(Error::unavailable().detail("email codes are not configured"));
    };
    let recent: Option<(OffsetDateTime,)> =
        sqlx::query_as("select created_at from sotun.login_codes where email = $1")
            .bind(&email)
            .fetch_optional(pool)
            .await?;
    if let Some((at,)) = recent {
        let wait = RESEND_SECS - (OffsetDateTime::now_utc() - at).whole_seconds();
        if wait > 0 {
            return Err(Error::too_many_requests(wait as u64));
        }
    }
    let code = new_code();
    sqlx::query(
        "insert into sotun.login_codes (email, code_hash, attempts, expires_at, created_at)
         values ($1, $2, 0, $3, now())
         on conflict (email) do update set code_hash = $2, attempts = 0, expires_at = $3, created_at = now()",
    )
    .bind(&email)
    .bind(&hash(&email, &code)[..])
    .bind(OffsetDateTime::now_utc() + Duration::minutes(TTL_MIN))
    .execute(pool)
    .await?;
    let subject = format!("Your {app_name} sign-in code: {code}");
    let body = format!(
        "Your {app_name} sign-in code is {code}.\n\nIt works for {TTL_MIN} minutes. If you did not ask for it, ignore this email."
    );
    mailer(email, subject, body).await
}
/// Check and burn the one-time code of the email (attempt counter, expiry, single use).
pub(crate) async fn consume(pool: &PgPool, email: &str, code: &str) -> Result<()> {
    check(pool, email, code).await?;
    burn(pool, email).await
}

fn bad() -> Error {
    Error::unauthorized().detail("wrong or expired code")
}

/// Compare without using the code up; every call counts as an attempt.
async fn check(pool: &PgPool, email: &str, code: &str) -> Result<()> {
    let row: Option<(Vec<u8>, i32, OffsetDateTime)> = sqlx::query_as(
        "update sotun.login_codes set attempts = attempts + 1 where email = $1
         returning code_hash, attempts, expires_at",
    )
    .bind(email)
    .fetch_optional(pool)
    .await?;
    let Some((h, attempts, exp)) = row else {
        return Err(bad());
    };
    if attempts > MAX_ATTEMPTS || exp < OffsetDateTime::now_utc() {
        sqlx::query("delete from sotun.login_codes where email = $1")
            .bind(email)
            .execute(pool)
            .await?;
        return Err(bad());
    }
    let given = hash(email, code.trim());
    let same = h.len() == 32
        && h.iter()
            .zip(given.iter())
            .fold(0u8, |a, (x, y)| a | (x ^ y))
            == 0;
    if same { Ok(()) } else { Err(bad()) }
}

async fn burn(pool: &PgPool, email: &str) -> Result<()> {
    // single use: only the request that deletes the row wins
    let gone = sqlx::query("delete from sotun.login_codes where email = $1")
        .bind(email)
        .execute(pool)
        .await?;
    if gone.rows_affected() == 0 {
        return Err(bad());
    }
    Ok(())
}

/// Check a code; on success open a session (account created on first use).
pub async fn verify(
    pool: &PgPool,
    email: &str,
    code: &str,
    totp: Option<&str>,
    ip: Option<String>,
    ua: Option<String>,
) -> Result<(String, User)> {
    let email = service::normalize_email(email)?;
    check(pool, &email, code).await?;
    let known = find_user(pool, &email).await?;
    // before the emailed code is used up, so the person can send both together
    if let Some(u) = &known {
        crate::totp::second_factor(pool, u.id, totp).await?;
    }
    burn(pool, &email).await?;
    let user = match known {
        Some(u) => u,
        None => {
            crate::signup_policy::SignupPolicy::from_env().check(&email)?;
            create_user(pool, &email, None).await?
        }
    };
    let clear = service::open_session(pool, user.id, ip, ua).await?;
    Ok((clear, user))
}

pub(crate) async fn find_user(pool: &PgPool, email: &str) -> Result<Option<User>> {
    let r: Option<(Uuid, Option<OffsetDateTime>)> =
        sqlx::query_as("select id, disabled_at from sotun.users where lower(email) = $1")
            .bind(email)
            .fetch_optional(pool)
            .await?;
    match r {
        Some((_, Some(_))) => Err(Error::unauthorized().detail("wrong or expired code")),
        Some((id, None)) => Ok(Some(service::load_user(pool, id).await?)),
        None => Ok(None),
    }
}

pub(crate) async fn create_user(pool: &PgPool, email: &str, name: Option<&str>) -> Result<User> {
    let name = name
        .map(str::to_string)
        .unwrap_or_else(|| email.split('@').next().unwrap_or("").to_string());
    Ok(sqlx::query_as::<_, User>(
        "insert into sotun.users (id, email, display_name, password_hash, is_operator)
         values ($1, $2, $3, null, false)
         returning id, email, display_name, locale, is_operator",
    )
    .bind(Uuid::now_v7())
    .bind(email)
    .bind(name)
    .fetch_one(pool)
    .await?)
}
