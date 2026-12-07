//! Password policy and argon2id hashing (copied from Portal-v2 `portal-auth::password`).
//! Blocking and CPU heavy: call through `tokio::task::spawn_blocking` (see `service`).

use std::sync::OnceLock;

use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use sotun_types::{Error, Result};

pub const MIN_LEN: usize = 10;
pub const MAX_LEN: usize = 256;
pub const WEAK_CODE: &str = "auth.weak_password";

const COMMON: &[&str] = &[
    "1234567890",
    "12345678901",
    "123456789012",
    "0123456789",
    "0987654321",
    "9876543210",
    "1111111111",
    "0000000000",
    "1234512345",
    "qwertyuiop",
    "qwertyuiopasdf",
    "asdfghjkl",
    "asdfghjklqwerty",
    "1q2w3e4r5t",
    "1q2w3e4r5t6y",
    "qazwsxedc",
    "zxcvbnm123",
    "abcdefghij",
    "abcd123456",
    "abcde12345",
    "abc1234567",
    "password",
    "password1",
    "password12",
    "password123",
    "password1234",
    "password12345",
    "passw0rd123",
    "p@ssw0rd123",
    "p@ssword123",
    "letmein123",
    "letmein1234",
    "welcome123",
    "welcome1234",
    "welcome12345",
    "iloveyou12",
    "iloveyou123",
    "admin12345",
    "admin123456",
    "administrator",
    "changeme123",
    "changeme1234",
    "trustno1234",
    "superman123",
    "football123",
    "baseball123",
    "dragon12345",
    "monkey12345",
    "sunshine123",
    "princess123",
    "master12345",
    "shadow12345",
    "internet123",
    "computer123",
    "1234567891",
    "1122334455",
    "9999999999",
    "5555555555",
    "123456789a",
    "a123456789",
    "a1234567890",
];

/// Check the policy; every failure is a 422 `auth.weak_password`.
pub fn validate(password: &str) -> Result<()> {
    let len = password.chars().count();
    if !(MIN_LEN..=MAX_LEN).contains(&len) {
        return Err(Error::unprocessable(WEAK_CODE).detail(format!(
            "password must be {MIN_LEN} to {MAX_LEN} characters"
        )));
    }
    let lower = password.to_lowercase();
    let mut chars = lower.chars();
    let first = chars.next().unwrap_or(' ');
    if chars.all(|c| c == first) {
        return Err(Error::unprocessable(WEAK_CODE).detail("password is too simple"));
    }
    if COMMON.contains(&lower.as_str()) {
        return Err(Error::unprocessable(WEAK_CODE).detail("password is too common"));
    }
    Ok(())
}

/// argon2id PHC string with a fresh random salt.
pub fn hash(password: &str) -> Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| {
            tracing::error!(error = %e, "argon2 hashing failed");
            Error::internal()
        })
}

/// Verify against a PHC string; any parse or mismatch error is `false`.
pub fn verify(password: &str, phc: &str) -> bool {
    Argon2::default()
        .verify_password(password.as_bytes(), phc)
        .is_ok()
}

/// Hash of a random value nobody knows; login verifies against it for unknown emails so known
/// and unknown addresses cost the same.
pub fn dummy_hash() -> &'static str {
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY.get_or_init(|| {
        let mut raw = [0u8; 32];
        rand::fill(&mut raw[..]);
        let secret: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        hash(&secret).unwrap_or_default()
    })
}
