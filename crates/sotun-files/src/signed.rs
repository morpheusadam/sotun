//! Tokens of the signed file links: `base64(slug|file|user|expiry).base64(HMAC-SHA256)`.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use uuid::Uuid;

pub struct Claim {
    pub slug: String,
    pub file: Uuid,
    pub user: Uuid,
}

fn mac(key: &[u8], data: &[u8]) -> Hmac<Sha256> {
    let mut m =
        <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("hmac accepts any key length");
    m.update(b"sotun.file.link\0");
    m.update(data);
    m
}

pub fn issue(key: &[u8], slug: &str, file: Uuid, user: Uuid, exp: i64) -> String {
    let data = format!("{slug}|{}|{}|{exp}", file.simple(), user.simple());
    let tag = mac(key, data.as_bytes()).finalize().into_bytes();
    format!("{}.{}", B64.encode(&data), B64.encode(tag))
}

/// `None` for a bad signature, a malformed token or one past its expiry.
pub fn verify(key: &[u8], token: &str, now: i64) -> Option<Claim> {
    let (data, tag) = token.split_once('.')?;
    let data = B64.decode(data).ok()?;
    let tag = B64.decode(tag).ok()?;
    mac(key, &data).verify_slice(&tag).ok()?;
    let text = String::from_utf8(data).ok()?;
    let mut it = text.split('|');
    let (slug, file, user, exp) = (it.next()?, it.next()?, it.next()?, it.next()?);
    if it.next().is_some() || exp.parse::<i64>().ok()? <= now {
        return None;
    }
    Some(Claim {
        slug: slug.to_string(),
        file: Uuid::try_parse(file).ok()?,
        user: Uuid::try_parse(user).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_issued_token_works_and_only_until_it_expires() {
        let (file, user) = (Uuid::new_v4(), Uuid::new_v4());
        let t = issue(b"k1", "team", file, user, 100);
        let c = verify(b"k1", &t, 99).expect("valid");
        assert_eq!((c.slug.as_str(), c.file, c.user), ("team", file, user));
        assert!(verify(b"k1", &t, 100).is_none(), "expired");
        assert!(verify(b"k2", &t, 1).is_none(), "other key");
        let forged = issue(b"k2", "team", file, user, 1000);
        let (data, _) = forged.split_once('.').unwrap();
        let (_, tag) = t.split_once('.').unwrap();
        assert!(
            verify(b"k1", &format!("{data}.{tag}"), 1).is_none(),
            "swapped data"
        );
        assert!(verify(b"k1", "nonsense", 1).is_none());
    }
}
