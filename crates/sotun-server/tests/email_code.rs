//! Email one-time codes (D-EMAIL-CODE, DP App item 11) through the real router.
mod common;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use common::{Harness, uniq};
use serde_json::{Value, json};
use sotun_server::{AppState, build_kernel, router};
use tower::ServiceExt;

static SENT: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn sent() -> &'static Mutex<HashMap<String, String>> {
    SENT.get_or_init(Default::default)
}

fn install_mailer() {
    sotun_auth::codes::set_mailer(std::sync::Arc::new(|to, subject, _body| {
        Box::pin(async move {
            let code = subject.rsplit(": ").next().unwrap_or("").to_string();
            sent().lock().unwrap().insert(to, code);
            Ok(())
        })
    }));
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
async fn code_signs_in_creates_account_and_is_single_use() {
    let Some(h) = Harness::new().await else {
        return;
    };
    install_mailer();
    let email = format!("code-{}@example.com", uniq());
    let ip = "10.77.1.1";

    let (st, _) = post(
        &h,
        ip,
        "/api/v1/auth/code/request",
        json!({ "email": email }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let code = sent().lock().unwrap().get(&email).cloned().expect("mailed");
    assert_eq!(code.len(), 6);

    // resend inside 30 s is refused
    let (st, _) = post(
        &h,
        ip,
        "/api/v1/auth/code/request",
        json!({ "email": email }),
    )
    .await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);

    let wrong = if code == "000000" { "111111" } else { "000000" };
    let body = json!({ "email": email, "code": wrong });
    let (st, _) = post(&h, ip, "/api/v1/auth/code/verify", body).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let body = json!({ "email": email, "code": code });
    let (st, v) = post(&h, ip, "/api/v1/auth/code/verify", body.clone()).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["token"].as_str().is_some_and(|t| !t.is_empty()));
    assert_eq!(v["user"]["email"], email);

    // single use
    let (st, _) = post(&h, ip, "/api/v1/auth/code/verify", body).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn too_many_wrong_codes_burn_the_code() {
    let Some(h) = Harness::new().await else {
        return;
    };
    install_mailer();
    let email = format!("burn-{}@example.com", uniq());
    let ip = "10.77.2.2";
    post(
        &h,
        ip,
        "/api/v1/auth/code/request",
        json!({ "email": email }),
    )
    .await;
    let code = sent().lock().unwrap().get(&email).cloned().expect("mailed");
    let wrong = if code == "000000" { "111111" } else { "000000" };
    for _ in 0..5 {
        let body = json!({ "email": email, "code": wrong });
        let (st, _) = post(&h, ip, "/api/v1/auth/code/verify", body).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }
    let body = json!({ "email": email, "code": code });
    let (st, _) = post(&h, ip, "/api/v1/auth/code/verify", body).await;
    assert!(st == StatusCode::UNAUTHORIZED || st == StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn passwordless_account_deletes_with_a_fresh_code() {
    let Some(h) = Harness::new().await else {
        return;
    };
    install_mailer();
    let email = format!("del-{}@example.com", uniq());
    let ip = "10.77.2.1";
    let req = json!({ "email": email });
    post(&h, ip, "/api/v1/auth/code/request", req.clone()).await;
    let code = sent().lock().unwrap().get(&email).cloned().expect("mailed");
    let (st, v) = post(
        &h,
        ip,
        "/api/v1/auth/code/verify",
        json!({ "email": email, "code": code }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let token = v["token"].as_str().unwrap().to_string();

    // no code, no deletion
    let (st, _) = post_bearer(&h, ip, &token, json!({ "password": "" })).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    // wrong code refused
    let (st, _) = post_bearer(&h, ip, &token, json!({ "password": "", "code": "123456" })).await;
    assert!(st == StatusCode::UNAUTHORIZED || st == StatusCode::UNPROCESSABLE_ENTITY);

    // fresh code (wait out the 30 s resend gate by clearing it in the DB)
    sqlx::query("delete from sotun.login_codes where email = $1")
        .bind(&email)
        .execute(&h.pool)
        .await
        .unwrap();
    post(&h, ip, "/api/v1/auth/code/request", req).await;
    let code = sent().lock().unwrap().get(&email).cloned().expect("mailed");
    let (st, v) = post_bearer(&h, ip, &token, json!({ "password": "", "code": code })).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _) = post_bearer(&h, ip, &token, json!({ "password": "", "code": code })).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

async fn post_bearer(h: &Harness, ip: &str, token: &str, body: Value) -> (StatusCode, Value) {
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
        .uri("/api/v1/auth/account/delete")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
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
