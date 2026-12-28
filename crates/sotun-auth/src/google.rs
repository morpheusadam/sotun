//! Google sign-in: verify a Google ID token (RS256 JWT) and open a session (D-GOOGLE-SIGNIN, DP App item 11).
//!
//! The mobile app gets an ID token from Android Credential Manager and posts it to `/auth/google`.
//! The token is checked against Google's public keys (JWKS, cached 1 h): signature, issuer, audience
//! (`SOTUN_GOOGLE_CLIENT_IDS`, comma separated), expiry and `email_verified`. The account is matched by
//! its Google-verified email and created without a password on first use (sign-up policy applies).
//! Key download is a hook ([`set_jwks_fetcher`]) so tests run without the network.
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration as StdDuration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use sotun_types::{Error, Result};
use sqlx::PgPool;
use time::OffsetDateTime;

use crate::service::{self, User};

const JWKS_URL: &str = "https://www.googleapis.com/oauth2/v3/certs";
const CACHE_SECS: u64 = 3600;
const LEEWAY_SECS: i64 = 60;

pub type JwksFuture = Pin<Box<dyn Future<Output = Result<String>> + Send>>;
/// Returns the JWKS document as JSON text.
pub type JwksFetcher = Arc<dyn Fn() -> JwksFuture + Send + Sync>;

static FETCHER: OnceLock<Mutex<Option<JwksFetcher>>> = OnceLock::new();
static CACHE: OnceLock<Mutex<Option<(Instant, String)>>> = OnceLock::new();

/// Replace how Google's keys are downloaded (tests); also clears the cache.
pub fn set_jwks_fetcher(f: JwksFetcher) {
    *FETCHER.get_or_init(Default::default).lock().unwrap() = Some(f);
    *CACHE.get_or_init(Default::default).lock().unwrap() = None;
}

/// Allowed OAuth client ids from `SOTUN_GOOGLE_CLIENT_IDS`.
pub fn client_ids() -> Vec<String> {
    std::env::var("SOTUN_GOOGLE_CLIENT_IDS")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

async fn fetch_default() -> Result<String> {
    let c = reqwest::Client::builder()
        .timeout(StdDuration::from_secs(10))
        .build()
        .map_err(|e| Error::unavailable().detail(e.to_string()))?;
    let r = c
        .get(JWKS_URL)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| Error::unavailable().detail(format!("google keys: {e}")))?;
    r.text()
        .await
        .map_err(|e| Error::unavailable().detail(e.to_string()))
}

async fn jwks(force: bool) -> Result<String> {
    if !force
        && let Some((at, s)) = CACHE.get_or_init(Default::default).lock().unwrap().clone()
        && at.elapsed().as_secs() < CACHE_SECS
    {
        return Ok(s);
    }
    let custom = FETCHER
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .clone();
    let s = match custom {
        Some(f) => f().await?,
        None => fetch_default().await?,
    };
    *CACHE.get_or_init(Default::default).lock().unwrap() = Some((Instant::now(), s.clone()));
    Ok(s)
}

#[derive(Deserialize)]
struct Jwk {
    kid: Option<String>,
    kty: String,
    n: Option<String>,
    e: Option<String>,
}

#[derive(Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: Option<String>,
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    aud: serde_json::Value,
    exp: i64,
    sub: String,
    email: Option<String>,
    email_verified: Option<serde_json::Value>,
    name: Option<String>,
}

/// What a valid token proves.
#[derive(Debug, PartialEq)]
pub struct Identity {
    pub sub: String,
    pub email: String,
    pub name: Option<String>,
}

fn bad() -> Error {
    Error::unauthorized().detail("invalid Google token")
}

fn b64(s: &str) -> Result<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(s).map_err(|_| bad())
}

/// Pure check of a token against a JWKS document (no network, no database).
pub fn verify_token(
    token: &str,
    jwks_json: &str,
    client_ids: &[String],
    now: i64,
) -> Result<Identity> {
    let mut parts = token.split('.');
    let (Some(h), Some(p), Some(s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad());
    };
    let header: Header = serde_json::from_slice(&b64(h)?).map_err(|_| bad())?;
    if header.alg != "RS256" {
        return Err(bad());
    }
    let keys: Jwks = serde_json::from_str(jwks_json).map_err(|_| bad())?;
    let key = keys
        .keys
        .iter()
        .find(|k| k.kty == "RSA" && k.kid.is_some() && k.kid == header.kid)
        .ok_or_else(bad)?;
    let (n, e) = (
        b64(key.n.as_deref().ok_or_else(bad)?)?,
        b64(key.e.as_deref().ok_or_else(bad)?)?,
    );
    let pk = ring::signature::RsaPublicKeyComponents { n: &n, e: &e };
    pk.verify(
        &ring::signature::RSA_PKCS1_2048_8192_SHA256,
        format!("{h}.{p}").as_bytes(),
        &b64(s)?,
    )
    .map_err(|_| bad())?;
    let c: Claims = serde_json::from_slice(&b64(p)?).map_err(|_| bad())?;
    if c.iss != "https://accounts.google.com" && c.iss != "accounts.google.com" {
        return Err(bad());
    }
    let aud_ok = match &c.aud {
        serde_json::Value::String(a) => client_ids.iter().any(|i| i == a),
        serde_json::Value::Array(v) => v.iter().any(|a| {
            a.as_str()
                .is_some_and(|a| client_ids.iter().any(|i| i == a))
        }),
        _ => false,
    };
    if !aud_ok || c.exp + LEEWAY_SECS < now {
        return Err(bad());
    }
    let verified = match &c.email_verified {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => s == "true",
        _ => false,
    };
    let email = c.email.ok_or_else(bad)?;
    if !verified || c.sub.is_empty() {
        return Err(bad());
    }
    Ok(Identity {
        sub: c.sub,
        email,
        name: c.name,
    })
}

/// (n, e) big-endian from a DER `RSAPublicKey` (test helper).
pub fn rsa_public_parts(der: &[u8]) -> (Vec<u8>, Vec<u8>) {
    fn tlv(b: &[u8]) -> (u8, &[u8], &[u8]) {
        let (t, l) = (b[0], b[1] as usize);
        let (len, off) = if l & 0x80 == 0 {
            (l, 2)
        } else {
            let k = l & 0x7f;
            (
                b[2..2 + k].iter().fold(0usize, |a, x| a << 8 | *x as usize),
                2 + k,
            )
        };
        (t, &b[off..off + len], &b[off + len..])
    }
    let (_, seq, _) = tlv(der);
    let (_, n, rest) = tlv(seq);
    let (_, e, _) = tlv(rest);
    let strip = |v: &[u8]| {
        v.iter()
            .skip_while(|x| **x == 0)
            .copied()
            .collect::<Vec<_>>()
    };
    (strip(n), strip(e))
}

/// Verify a Google ID token and open a session (account created on first use).
pub async fn sign_in(
    pool: &PgPool,
    id_token: &str,
    totp: Option<&str>,
    ip: Option<String>,
    ua: Option<String>,
) -> Result<(String, User)> {
    let ids = client_ids();
    if ids.is_empty() {
        return Err(Error::unavailable().detail("Google sign-in is not configured"));
    }
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let mut res = verify_token(id_token, &jwks(false).await?, &ids, now);
    if res.is_err() {
        // Google rotates keys: retry once with a fresh download
        res = verify_token(id_token, &jwks(true).await?, &ids, now);
    }
    let id = res?;
    let email = service::normalize_email(&id.email)?;
    let user = match crate::codes::find_user(pool, &email).await? {
        Some(u) => {
            crate::totp::second_factor(pool, u.id, totp).await?;
            u
        }
        None => {
            crate::signup_policy::SignupPolicy::from_env().check(&email)?;
            crate::codes::create_user(pool, &email, id.name.as_deref()).await?
        }
    };
    let clear = service::open_session(pool, user.id, ip, ua).await?;
    Ok((clear, user))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};

    const KEY_B64: &str = include_str!("../testdata/rsa2048.b64");

    fn pair() -> RsaKeyPair {
        let der = base64::engine::general_purpose::STANDARD
            .decode(KEY_B64.trim())
            .unwrap();
        RsaKeyPair::from_der(&der).unwrap()
    }

    fn jwks_doc(kp: &RsaKeyPair, kid: &str) -> String {
        let (c, e) = rsa_public_parts(kp.public().as_ref());
        serde_json::json!({"keys":[{"kid":kid,"kty":"RSA","alg":"RS256","n":URL_SAFE_NO_PAD.encode(c),"e":URL_SAFE_NO_PAD.encode(e)}]}).to_string()
    }

    fn token(kp: &RsaKeyPair, kid: &str, claims: serde_json::Value) -> String {
        let h = URL_SAFE_NO_PAD
            .encode(serde_json::json!({"alg":"RS256","kid":kid,"typ":"JWT"}).to_string());
        let p = URL_SAFE_NO_PAD.encode(claims.to_string());
        let msg = format!("{h}.{p}");
        let mut sig = vec![0; kp.public().modulus_len()];
        kp.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            msg.as_bytes(),
            &mut sig,
        )
        .unwrap();
        format!("{msg}.{}", URL_SAFE_NO_PAD.encode(sig))
    }

    fn claims() -> serde_json::Value {
        serde_json::json!({"iss":"https://accounts.google.com","aud":"cid.apps.googleusercontent.com",
            "exp":2_000_000_000,"sub":"123","email":"a@example.com","email_verified":true,"name":"A"})
    }
    fn ids() -> Vec<String> {
        vec!["cid.apps.googleusercontent.com".into()]
    }

    #[test]
    fn accepts_valid_token() {
        let kp = pair();
        let t = token(&kp, "k1", claims());
        let id = verify_token(&t, &jwks_doc(&kp, "k1"), &ids(), 1_900_000_000).unwrap();
        assert_eq!(id.email, "a@example.com");
        assert_eq!(id.sub, "123");
    }

    #[test]
    fn rejects_bad_tokens() {
        let kp = pair();
        let doc = jwks_doc(&kp, "k1");
        let now = 1_900_000_000;
        let mut c = claims();
        c["aud"] = "other".into();
        assert!(verify_token(&token(&kp, "k1", c), &doc, &ids(), now).is_err());
        let mut c = claims();
        c["iss"] = "https://evil.example".into();
        assert!(verify_token(&token(&kp, "k1", c), &doc, &ids(), now).is_err());
        let mut c = claims();
        c["exp"] = 1_000.into();
        assert!(verify_token(&token(&kp, "k1", c), &doc, &ids(), now).is_err());
        let mut c = claims();
        c["email_verified"] = false.into();
        assert!(verify_token(&token(&kp, "k1", c), &doc, &ids(), now).is_err());
        // unknown key id
        assert!(verify_token(&token(&kp, "zz", claims()), &doc, &ids(), now).is_err());
        // tampered payload
        let t = token(&kp, "k1", claims());
        let mut parts: Vec<String> = t.split('.').map(String::from).collect();
        let mut c = claims();
        c["email"] = "root@example.com".into();
        parts[1] = URL_SAFE_NO_PAD.encode(c.to_string());
        assert!(verify_token(&parts.join("."), &doc, &ids(), now).is_err());
        // alg none
        assert!(verify_token("e30.e30.", &doc, &ids(), now).is_err());
    }
}
