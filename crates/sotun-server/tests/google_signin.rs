//! Google sign-in (D-GOOGLE-SIGNIN, DP App item 11) through the real router with a fake JWKS.
mod common;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use common::{Harness, uniq};
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde_json::{Value, json};
use sotun_server::{AppState, build_kernel, router};
use tower::ServiceExt;

const AUD: &str = "test-client.apps.googleusercontent.com";

fn pair() -> RsaKeyPair {
    let der = STANDARD
        .decode(include_str!("../../sotun-auth/testdata/rsa2048.b64").trim())
        .unwrap();
    RsaKeyPair::from_der(&der).unwrap()
}

fn token(email: &str, aud: &str) -> String {
    let kp = pair();
    let h = URL_SAFE_NO_PAD.encode(json!({"alg":"RS256","kid":"k1"}).to_string());
    let p = URL_SAFE_NO_PAD.encode(
        json!({"iss":"https://accounts.google.com","aud":aud,"exp":4_000_000_000i64,
            "sub":"sub-1","email":email,"email_verified":true,"name":"Gina Test"})
        .to_string(),
    );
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

async fn post(h: &Harness, ip: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let kernel = build_kernel(&h.cfg, &h.pool).expect("kernel");
    let mcp = sotun_mcp::McpServer::new(kernel.clone());
    let app = router(AppState {
        pool: h.pool.clone(),
        cfg: h.cfg.clone(),
        kernel,
        mcp,
    });
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    req.extensions_mut().insert(ConnectInfo(
        format!("{ip}:4000")
            .parse::<std::net::SocketAddr>()
            .unwrap(),
    ));
    let resp = app.oneshot(req).await.expect("infallible");
    let (parts, b) = resp.into_parts();
    let bytes = axum::body::to_bytes(b, 1 << 20).await.unwrap();
    (
        parts.status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn google_token_signs_in_creates_account_and_rejects_wrong_audience() {
    let Some(h) = Harness::new().await else {
        return;
    };
    // SAFETY: this test binary has a single test touching the process environment.
    unsafe { std::env::set_var("SOTUN_GOOGLE_CLIENT_IDS", AUD) };
    let kp = pair();
    let (n, e) = sotun_auth::google::rsa_public_parts(kp.public().as_ref());
    let jwks = json!({"keys":[{"kid":"k1","kty":"RSA","alg":"RS256",
        "n":URL_SAFE_NO_PAD.encode(n),
        "e":URL_SAFE_NO_PAD.encode(e)}]})
    .to_string();
    sotun_auth::google::set_jwks_fetcher(std::sync::Arc::new(move || {
        let j = jwks.clone();
        Box::pin(async move { Ok(j) })
    }));
    let email = format!("g-{}@example.com", uniq());
    let ip = "10.78.1.1";
    let (st, body) = post(
        &h,
        ip,
        "/api/v1/auth/google",
        json!({"id_token": token(&email, AUD)}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["email"], email);
    assert!(body["token"].as_str().is_some_and(|t| t.len() > 20));
    // same account on the second sign-in
    let (st, again) = post(
        &h,
        ip,
        "/api/v1/auth/google",
        json!({"id_token": token(&email, AUD)}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(again["user"]["id"], body["user"]["id"]);
    // token for another app is refused
    let (st, _) = post(
        &h,
        ip,
        "/api/v1/auth/google",
        json!({"id_token": token(&email, "other")}),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = post(
        &h,
        ip,
        "/api/v1/auth/google",
        json!({"id_token": "garbage"}),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}
