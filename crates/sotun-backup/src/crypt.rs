//! Password-protected backup files. [`seal`] turns the text of a backup into an opaque text
//! envelope and [`open`] reverses it; a wrong password or any changed byte fails the check.
//!
//! Format (four lines): `sotun-seal/1`, base64 salt (16 bytes), base64 nonce (12 bytes),
//! base64 ciphertext. Key = argon2id(password, salt); cipher = ChaCha20-Poly1305.
//! CPU heavy: call through `spawn_blocking`.
use argon2::Argon2;
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use chacha20poly1305::{
    ChaCha20Poly1305, Key, Nonce,
    aead::{Aead, AeadCore, KeyInit, OsRng, rand_core::RngCore},
};

/// First line of a sealed file.
pub const MAGIC: &str = "sotun-seal/1";
/// Shortest password accepted.
pub const MIN_PASSWORD: usize = 8;

/// Why a file could not be sealed or opened.
#[derive(Debug, PartialEq, Eq)]
pub enum CryptError {
    ShortPassword,
    NotSealed,
    Damaged,
    /// Wrong password, or the file was changed.
    Rejected,
}

impl std::fmt::Display for CryptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::ShortPassword => "the password is too short",
            Self::NotSealed => "the file is not password protected",
            Self::Damaged => "the protected file is damaged",
            Self::Rejected => "wrong password, or the file was changed",
        })
    }
}

impl std::error::Error for CryptError {}

/// True when `text` is a sealed envelope.
pub fn is_sealed(text: &str) -> bool {
    text.starts_with(MAGIC) && text[MAGIC.len()..].starts_with('\n')
}

fn key(password: &str, salt: &[u8]) -> Result<Key, CryptError> {
    let mut out = [0u8; 32];
    Argon2::default()
        .hash_password_into(password.as_bytes(), salt, &mut out)
        .map_err(|_| CryptError::Damaged)?;
    Ok(Key::from(out))
}

/// Protect `plain` with `password`.
pub fn seal(plain: &str, password: &str) -> Result<String, CryptError> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(CryptError::ShortPassword);
    }
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);
    let cipher = ChaCha20Poly1305::new(&key(password, &salt)?);
    let nonce = ChaCha20Poly1305::generate_nonce(&mut OsRng);
    let body = cipher
        .encrypt(&nonce, plain.as_bytes())
        .map_err(|_| CryptError::Damaged)?;
    Ok(format!(
        "{MAGIC}\n{}\n{}\n{}\n",
        B64.encode(salt),
        B64.encode(nonce),
        B64.encode(body)
    ))
}

/// Read a sealed envelope back into the original text.
pub fn open(sealed: &str, password: &str) -> Result<String, CryptError> {
    if !is_sealed(sealed) {
        return Err(CryptError::NotSealed);
    }
    let mut lines = sealed.lines().skip(1);
    let mut next = || -> Result<Vec<u8>, CryptError> {
        B64.decode(lines.next().ok_or(CryptError::Damaged)?.trim())
            .map_err(|_| CryptError::Damaged)
    };
    let (salt, nonce, body) = (next()?, next()?, next()?);
    if salt.len() != 16 || nonce.len() != 12 {
        return Err(CryptError::Damaged);
    }
    let cipher = ChaCha20Poly1305::new(&key(password, &salt)?);
    let plain = cipher
        .decrypt(Nonce::from_slice(&nonce), body.as_slice())
        .map_err(|_| CryptError::Rejected)?;
    String::from_utf8(plain).map_err(|_| CryptError::Damaged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let s = seal("{\"a\":1}\nline two\n", "correct horse").unwrap();
        assert!(is_sealed(&s) && !s.contains("line two"));
        assert_eq!(open(&s, "correct horse").unwrap(), "{\"a\":1}\nline two\n");
    }

    #[test]
    fn wrong_password_and_tampering_fail() {
        let s = seal("data", "correct horse").unwrap();
        assert_eq!(open(&s, "wrong horse!").unwrap_err(), CryptError::Rejected);
        let mut lines: Vec<String> = s.lines().map(String::from).collect();
        let mut body = B64.decode(&lines[3]).unwrap();
        body[0] ^= 1;
        lines[3] = B64.encode(body);
        assert_eq!(
            open(&lines.join("\n"), "correct horse").unwrap_err(),
            CryptError::Rejected
        );
    }

    #[test]
    fn short_password_and_plain_text_refused() {
        assert_eq!(seal("x", "short").unwrap_err(), CryptError::ShortPassword);
        assert_eq!(
            open("{\"format\":1}", "whatever123").unwrap_err(),
            CryptError::NotSealed
        );
        assert!(!is_sealed("sotun-seal/10"));
    }

    #[test]
    fn two_seals_differ() {
        assert_ne!(
            seal("same", "correct horse").unwrap(),
            seal("same", "correct horse").unwrap()
        );
    }
}
