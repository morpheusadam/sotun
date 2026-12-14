//! Persistent login lockout (D-LOCKOUT, DP App G9).
//!
//! The in-memory [`crate::limit::Limiter`] counts failures fast but forgets them on restart and is
//! not shared between instances. When it blocks an (account, address) key, the block is also written
//! to `sotun.auth_lockouts`; every instance checks that row before verifying a password. Repeated
//! blocks inside 24 h double the lock (10 min, 20 min, ... up to 24 h). A right password clears it.
use sotun_types::Error;
use sqlx::PgPool;

/// First lock length in seconds (matches the in-memory 10-minute window).
const BASE_SECS: i64 = 600;
/// Longest lock.
const MAX_SECS: i64 = 86_400;

/// `429` while the key is locked in the database. A database error never blocks a login.
pub async fn check(pool: &PgPool, key: &str) -> Result<(), Error> {
    let left: Option<i64> = sqlx::query_scalar(
        "select ceil(extract(epoch from (locked_until - now())))::bigint          from sotun.auth_lockouts where key = $1 and locked_until > now()",
    )
    .bind(key)
    .fetch_optional(pool)
    .await
    .unwrap_or(None);
    match left {
        Some(s) => Err(Error::too_many_requests(s.max(1) as u64)),
        None => Ok(()),
    }
}

/// Lock the key; strikes double the length when the previous lock is less than 24 h old.
pub async fn lock(pool: &PgPool, key: &str) {
    let r = sqlx::query(
        "insert into sotun.auth_lockouts (key, strikes, locked_until)          values ($1, 1, now() + make_interval(secs => $2))          on conflict (key) do update set            strikes = case when sotun.auth_lockouts.updated_at > now() - interval '24 hours'                           then least(sotun.auth_lockouts.strikes + 1, 8) else 1 end,            locked_until = now() + make_interval(secs => least($2 * power(2,                           case when sotun.auth_lockouts.updated_at > now() - interval '24 hours'                                then least(sotun.auth_lockouts.strikes + 1, 8) else 1 end - 1), $3)),            updated_at = now()",
    )
    .bind(key)
    .bind(BASE_SECS as f64)
    .bind(MAX_SECS as f64)
    .execute(pool)
    .await;
    if let Err(e) = r {
        tracing::warn!(error = %e, "could not write the login lockout");
    }
}

/// The right password was typed: forget the key.
pub async fn clear(pool: &PgPool, key: &str) {
    let _ = sqlx::query("delete from sotun.auth_lockouts where key = $1")
        .bind(key)
        .execute(pool)
        .await;
}
