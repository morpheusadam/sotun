//! OAuth 2.1 pieces for the MCP door (AI-Assistant-and-MCP spec section 3.3 / 8).
//!
//! Pure, testable functions plus two discovery routes:
//! - RFC 9728 protected-resource metadata: `/.well-known/oauth-protected-resource[/mcp]`
//! - RFC 8414 authorization-server metadata: `/.well-known/oauth-authorization-server`
//! - PKCE (S256 only), RFC 8707 audience check, scope clamp (never post/admin), a single-use
//!   authorization-code store bound to PKCE challenge, client and resource.
//!
//! Token minting and the consent screen are wired by the app on top of [`CodeStore`]; nothing here
//! talks to the network.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sotun_core::Config;
use sotun_kernel::Kernel;
use uuid::Uuid;

use crate::AppState;

/// Scopes an app offers to AI clients; a kernel resource, default `sotun.read` + `sotun.draft`.
/// Scopes that grant posting or admin are always dropped by [`clamp_scopes`].
#[derive(Debug, Clone)]
pub struct OAuthScopes(pub Vec<String>);

impl Default for OAuthScopes {
    fn default() -> Self {
        Self(vec!["sotun.read".into(), "sotun.draft".into()])
    }
}

/// True when a scope would allow posting or admin work (never granted to AI clients).
pub fn is_forbidden_scope(s: &str) -> bool {
    let last = s.rsplit(['.', ':', '/']).next().unwrap_or(s);
    matches!(last, "post" | "admin" | "write" | "*" | "all")
}

/// Requested scope string (space separated) intersected with what is allowed, minus post/admin.
pub fn clamp_scopes(requested: &str, allowed: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for s in requested.split_whitespace() {
        if is_forbidden_scope(s) || !allowed.iter().any(|a| a == s) || out.iter().any(|o| o == s) {
            continue;
        }
        out.push(s.to_string());
    }
    out
}

/// PKCE (RFC 7636) verification. Only `S256` is accepted; `plain` is refused.
pub fn verify_pkce(verifier: &str, challenge: &str, method: &str) -> bool {
    if method != "S256" {
        return false;
    }
    let ok_len = (43..=128).contains(&verifier.len());
    let ok_chars = verifier
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'));
    if !(ok_len && ok_chars) {
        return false;
    }
    let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    // compare every byte, no early exit
    computed.len() == challenge.len()
        && computed
            .bytes()
            .zip(challenge.bytes())
            .fold(0u8, |a, (x, y)| a | (x ^ y))
            == 0
}

/// The S256 challenge for a verifier (used by clients and tests).
pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn norm(u: &str) -> &str {
    u.trim_end_matches('/')
}

/// RFC 8707: the token must have been issued for exactly this resource.
pub fn check_audience(token_audiences: &[String], resource: &str) -> bool {
    token_audiences.iter().any(|a| norm(a) == norm(resource))
}

/// `WWW-Authenticate` value for a 401 on the MCP door (RFC 9728 section 5.1).
pub fn www_authenticate(public_url: &str) -> String {
    format!(
        "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"",
        norm(public_url)
    )
}

/// RFC 9728 protected-resource metadata document.
pub fn protected_resource_metadata(public_url: &str, scopes: &[String]) -> Value {
    let base = norm(public_url);
    json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "scopes_supported": scopes,
        "bearer_methods_supported": ["header"],
        "resource_name": "Sotun MCP",
    })
}

/// RFC 8414 authorization-server metadata document.
pub fn authorization_server_metadata(public_url: &str, scopes: &[String]) -> Value {
    let base = norm(public_url);
    json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": scopes,
        "client_id_metadata_document_supported": true,
        "resource_indicators_supported": true,
    })
}

/// Why a code could not be redeemed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeError {
    Unknown,
    Expired,
    PkceMismatch,
    ResourceMismatch,
    ClientMismatch,
}

/// What an authorization code stands for.
#[derive(Debug, Clone)]
pub struct Grant {
    pub user_id: Uuid,
    pub client_id: String,
    pub resource: String,
    pub scopes: Vec<String>,
    pub challenge: String,
}

/// In-memory, single-use authorization codes (60 s).
#[derive(Default)]
pub struct CodeStore {
    codes: Mutex<HashMap<String, (Grant, Instant)>>,
}

const CODE_TTL: Duration = Duration::from_secs(60);

impl CodeStore {
    pub fn issue(&self, grant: Grant) -> String {
        let code = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let mut m = self.codes.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, (_, t)| t.elapsed() < CODE_TTL);
        m.insert(code.clone(), (grant, Instant::now()));
        code
    }

    /// Redeem once. A failed attempt still burns the code (a guessed or replayed code is dead).
    pub fn redeem(
        &self,
        code: &str,
        verifier: &str,
        client_id: &str,
        resource: &str,
    ) -> Result<Grant, CodeError> {
        let (g, t) = self
            .codes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(code)
            .ok_or(CodeError::Unknown)?;
        if t.elapsed() >= CODE_TTL {
            return Err(CodeError::Expired);
        }
        if g.client_id != client_id {
            return Err(CodeError::ClientMismatch);
        }
        if norm(&g.resource) != norm(resource) {
            return Err(CodeError::ResourceMismatch);
        }
        if !verify_pkce(verifier, &g.challenge, "S256") {
            return Err(CodeError::PkceMismatch);
        }
        Ok(g)
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/.well-known/oauth-protected-resource", get(prm))
        .route("/.well-known/oauth-protected-resource/mcp", get(prm))
        .route("/.well-known/oauth-authorization-server", get(as_meta))
}

fn scopes_of(k: &Kernel) -> Vec<String> {
    k.resource::<OAuthScopes>()
        .map(|s| {
            s.0.iter()
                .filter(|x| !is_forbidden_scope(x))
                .cloned()
                .collect()
        })
        .unwrap_or_else(|_| OAuthScopes::default().0)
}

async fn prm(State(cfg): State<Config>, State(k): State<Kernel>) -> Json<Value> {
    Json(protected_resource_metadata(&cfg.public_url, &scopes_of(&k)))
}

async fn as_meta(State(cfg): State<Config>, State(k): State<Kernel>) -> Json<Value> {
    Json(authorization_server_metadata(
        &cfg.public_url,
        &scopes_of(&k),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";

    fn grant(challenge: String) -> Grant {
        Grant {
            user_id: Uuid::new_v4(),
            client_id: "https://client.example/meta.json".into(),
            resource: "https://app.example/mcp".into(),
            scopes: vec!["sotun.read".into()],
            challenge,
        }
    }

    #[test]
    fn pkce_rfc7636_vector_and_rejections() {
        // RFC 7636 appendix B
        assert!(verify_pkce(
            V,
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
            "S256"
        ));
        assert!(!verify_pkce(
            V,
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cX",
            "S256"
        ));
        assert!(!verify_pkce(V, V, "plain"));
        assert!(!verify_pkce("short", &pkce_challenge("short"), "S256"));
    }

    #[test]
    fn audience_must_match_the_resource() {
        let aud = vec!["https://app.example/mcp".to_string()];
        assert!(check_audience(&aud, "https://app.example/mcp/"));
        assert!(!check_audience(&aud, "https://other.example/mcp"));
        assert!(!check_audience(&[], "https://app.example/mcp"));
    }

    #[test]
    fn scopes_never_include_post_or_admin() {
        let allowed: Vec<String> = [
            "sarbast.read",
            "sarbast.draft",
            "sarbast.post",
            "sarbast.admin",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let got = clamp_scopes(
            "sarbast.read sarbast.post sarbast.admin sarbast.draft sarbast.read nope",
            &allowed,
        );
        assert_eq!(got, vec!["sarbast.read", "sarbast.draft"]);
    }

    #[test]
    fn metadata_documents_are_well_formed() {
        let scopes = OAuthScopes::default().0;
        let p = protected_resource_metadata("https://app.example/", &scopes);
        assert_eq!(p["resource"], "https://app.example/mcp");
        assert_eq!(p["authorization_servers"][0], "https://app.example");
        assert_eq!(p["bearer_methods_supported"][0], "header");
        let a = authorization_server_metadata("https://app.example", &scopes);
        assert_eq!(a["code_challenge_methods_supported"], json!(["S256"]));
        assert_eq!(a["token_endpoint_auth_methods_supported"], json!(["none"]));
        assert!(www_authenticate("https://app.example/").contains(
            "resource_metadata=\"https://app.example/.well-known/oauth-protected-resource/mcp\""
        ));
    }

    #[test]
    fn code_is_single_use_and_bound() {
        let st = CodeStore::default();
        let c = st.issue(grant(pkce_challenge(V)));
        assert!(
            st.redeem(
                &c,
                V,
                "https://client.example/meta.json",
                "https://app.example/mcp"
            )
            .is_ok()
        );
        assert_eq!(
            st.redeem(
                &c,
                V,
                "https://client.example/meta.json",
                "https://app.example/mcp"
            )
            .unwrap_err(),
            CodeError::Unknown
        );
        let c = st.issue(grant(pkce_challenge(V)));
        assert_eq!(
            st.redeem(
                &c,
                V,
                "https://client.example/meta.json",
                "https://evil.example/mcp"
            )
            .unwrap_err(),
            CodeError::ResourceMismatch
        );
        // a failed attempt burns the code
        assert_eq!(
            st.redeem(
                &c,
                V,
                "https://client.example/meta.json",
                "https://app.example/mcp"
            )
            .unwrap_err(),
            CodeError::Unknown
        );
        let c = st.issue(grant(pkce_challenge(V)));
        assert_eq!(
            st.redeem(
                &c,
                "A".repeat(50).as_str(),
                "https://client.example/meta.json",
                "https://app.example/mcp"
            )
            .unwrap_err(),
            CodeError::PkceMismatch
        );
    }
}
