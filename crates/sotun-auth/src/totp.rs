//! Second sign-in step: time-based one-time codes (RFC 6238: SHA-1, 6 digits, 30 s) with single-use
//! recovery codes. Every door that opens a login session from a credential calls [`second_factor`].
use ring::hmac;
use sotun_core::secret::sha256;
use sotun_types::{Error, Result};
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

/// The first step was right and the account wants a code as well (nothing was guessed yet).
pub const REQUIRED_CODE: &str = "auth.totp_required";
/// The code was wrong, already used or out of its time window.
pub const WRONG_CODE: &str = "auth.totp_wrong";

const STEP_SECS: i64 = 30;
const RECOVERY_CODES: usize = 8;
/// Wrong codes in a row before the second step pauses, whichever door they came through.
const MAX_FAILS: i32 = 10;
const PAUSE: Duration = Duration::minutes(15);
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

fn base32(bytes: &[u8]) -> String {
    let (mut acc, mut bits, mut out) = (0u32, 0, String::new());
    for b in bytes {
        acc = acc << 8 | u32::from(*b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[(acc >> bits & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[(acc << (5 - bits) & 31) as usize] as char);
    }
    out
}

/// The 6-digit code of a 30-second step.
pub fn code_at(secret: &[u8], step: i64) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let tag = hmac::sign(&key, &step.to_be_bytes());
    let h = tag.as_ref();
    let at = (h[h.len() - 1] & 15) as usize;
    let n = u32::from_be_bytes([h[at] & 127, h[at + 1], h[at + 2], h[at + 3]]);
    format!("{:06}", n % 1_000_000)
}

/// The step a code belongs to, one step of clock drift allowed either way.
fn matching_step(secret: &[u8], code: &str, now: OffsetDateTime) -> Option<i64> {
    let step = now.unix_timestamp() / STEP_SECS;
    (step - 1..=step + 1).find(|s| code_at(secret, *s) == code)
}

/// Codes are typed by people: spaces and dashes do not count, letters are upper case.
fn clean(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_uppercase()
}

fn recovery_hash(user_id: Uuid, code: &str) -> Vec<u8> {
    sha256(format!("sotun-recovery:{user_id}:{code}").as_bytes()).to_vec()
}

fn wrong() -> Error {
    Error::new(401, WRONG_CODE).detail("wrong or already used code")
}

/// `(enabled, recovery codes left)`.
pub async fn status(pool: &PgPool, user_id: Uuid) -> Result<(bool, i32)> {
    let row: Option<(bool, i32)> = sqlx::query_as(
        "select confirmed_at is not null, cardinality(recovery) from sotun.user_totp where user_id = $1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.unwrap_or((false, 0)))
}

/// Start (or restart) a setup: a new secret as `(base32, otpauth:// link)`. Nothing is asked at
/// sign-in until [`enable`] proves that the authenticator app has it.
pub async fn setup(
    pool: &PgPool,
    user_id: Uuid,
    email: &str,
    issuer: &str,
) -> Result<(String, String)> {
    let secret: [u8; 20] = rand::random();
    let done = sqlx::query(
        "insert into sotun.user_totp (user_id, secret) values ($1, $2)
         on conflict (user_id) do update set secret = excluded.secret, last_step = 0, fails = 0, created_at = now()
         where sotun.user_totp.confirmed_at is null",
    )
    .bind(user_id)
    .bind(&secret[..])
    .execute(pool)
    .await?;
    if done.rows_affected() == 0 {
        return Err(Error::conflict("auth.totp_already_on"));
    }
    let key = base32(&secret);
    let enc = |s: &str| {
        s.bytes()
            .map(|b| match b {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    let link = format!(
        "otpauth://totp/{}:{}?secret={key}&issuer={}",
        enc(issuer),
        enc(email),
        enc(issuer)
    );
    Ok((key, link))
}

/// Finish a setup with a code from the app; returns the recovery codes, shown this once.
pub async fn enable(pool: &PgPool, user_id: Uuid, code: &str) -> Result<Vec<String>> {
    let secret: Option<Vec<u8>> = sqlx::query_scalar(
        "select secret from sotun.user_totp where user_id = $1 and confirmed_at is null",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    let Some(secret) = secret else {
        return Err(Error::conflict("auth.totp_no_setup"));
    };
    let step = matching_step(&secret, &clean(code), OffsetDateTime::now_utc()).ok_or_else(wrong)?;
    let codes: Vec<String> = (0..RECOVERY_CODES)
        .map(|_| base32(&rand::random::<[u8; 10]>()))
        .collect();
    let hashes: Vec<Vec<u8>> = codes.iter().map(|c| recovery_hash(user_id, c)).collect();
    // the secret is compared again: a setup restarted meanwhile has another one
    let done = sqlx::query(
        "update sotun.user_totp set confirmed_at = now(), last_step = $3, recovery = $4, fails = 0
         where user_id = $1 and secret = $2 and confirmed_at is null",
    )
    .bind(user_id)
    .bind(&secret)
    .bind(step)
    .bind(&hashes)
    .execute(pool)
    .await?;
    if done.rows_affected() == 0 {
        return Err(Error::conflict("auth.totp_no_setup"));
    }
    Ok(codes
        .iter()
        .map(|c| {
            c.as_bytes()
                .chunks(4)
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .collect::<Vec<_>>()
                .join("-")
        })
        .collect())
}

/// Turn the second step off (the caller has already checked the password and a code).
pub async fn disable(pool: &PgPool, user_id: Uuid) -> Result<()> {
    sqlx::query("delete from sotun.user_totp where user_id = $1")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Passes when the account has no second step, or when `code` is a fresh app code or an unused
/// recovery code. Each works once.
pub async fn second_factor(pool: &PgPool, user_id: Uuid, code: Option<&str>) -> Result<()> {
    let row: Option<(Vec<u8>, i32, Option<OffsetDateTime>)> = sqlx::query_as(
        "select secret, fails, last_fail_at from sotun.user_totp
         where user_id = $1 and confirmed_at is not null",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    let Some((secret, fails, last_fail)) = row else {
        return Ok(());
    };
    let code = clean(code.unwrap_or_default());
    if code.is_empty() {
        return Err(
            Error::new(401, REQUIRED_CODE).detail("enter the code of your authenticator app")
        );
    }
    let now = OffsetDateTime::now_utc();
    let paused_until = last_fail.map(|t| t + PAUSE).filter(|t| *t > now);
    if let (true, Some(until)) = (fails >= MAX_FAILS, paused_until) {
        return Err(Error::too_many_requests(
            (until - now).whole_seconds().max(1) as u64,
        ));
    }
    // each update is the check: of two requests with one code only the first changes a row
    let used = match matching_step(&secret, &code, now) {
        Some(step) => sqlx::query(
            "update sotun.user_totp set last_step = $2, fails = 0 where user_id = $1 and last_step < $2",
        )
        .bind(user_id)
        .bind(step),
        None => sqlx::query(
            "update sotun.user_totp set recovery = array_remove(recovery, $2), fails = 0
             where user_id = $1 and $2 = any(recovery)",
        )
        .bind(user_id)
        .bind(recovery_hash(user_id, &code)),
    }
    .execute(pool)
    .await?;
    if used.rows_affected() == 1 {
        return Ok(());
    }
    // after a pause the count starts again
    sqlx::query(
        "update sotun.user_totp set last_fail_at = now(),
           fails = case when last_fail_at < now() - make_interval(secs => $2) then 1 else fails + 1 end
         where user_id = $1",
    )
    .bind(user_id)
    .bind(PAUSE.as_seconds_f64())
    .execute(pool)
    .await?;
    Err(wrong())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_match_the_rfc_6238_vectors() {
        let key = b"12345678901234567890";
        for (t, want) in [
            (59, "287082"),
            (1111111109, "081804"),
            (1234567890, "005924"),
            (20000000000, "353130"),
        ] {
            assert_eq!(code_at(key, t / STEP_SECS), want);
        }
    }

    #[test]
    fn base32_matches_rfc_4648() {
        assert_eq!(base32(b"foobar"), "MZXW6YTBOI");
        assert_eq!(base32(b"foob"), "MZXW6YQ");
    }

    #[test]
    fn typed_codes_are_cleaned() {
        assert_eq!(clean(" 123 456 "), "123456");
        assert_eq!(clean("abcd-efgh"), "ABCDEFGH");
    }
}
