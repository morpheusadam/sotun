//! G9: persistent login lockout (D-LOCKOUT): a database lock refuses even the right password,
//! survives (is independent of) the in-memory limiter, expires, and doubles on repeat.
mod common;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use common::{Harness, PASSWORD};
use serde_json::json;
use std::net::SocketAddr;
use tower::ServiceExt;

async fn login(h: &Harness, email: &str, pw: &str, peer: &str) -> StatusCode {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/login")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "email": email, "password": pw }).to_string(),
        ))
        .unwrap();
    let addr: SocketAddr = format!("{peer}:4000").parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(addr));
    h.app.clone().oneshot(req).await.unwrap().status()
}

#[tokio::test]
async fn database_lock_blocks_then_expires_and_escalates() {
    let Some(h) = Harness::new().await else {
        common::skip(module_path!());
        return;
    };
    let a = h.actor("lockout").await;
    let peer = "198.51.100.77";
    assert_eq!(login(&h, &a.email, PASSWORD, peer).await, StatusCode::OK);
    let key = format!("{}\n{peer}", a.email.trim().to_lowercase());

    // a lock written by "another instance" refuses even the right password
    sotun_auth::lockout::lock(&h.pool, &key).await;
    assert_eq!(
        login(&h, &a.email, PASSWORD, peer).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    // another address is not affected
    assert_eq!(
        login(&h, &a.email, PASSWORD, "198.51.100.78").await,
        StatusCode::OK
    );

    // second lock inside 24 h doubles the length (about 20 min)
    sotun_auth::lockout::lock(&h.pool, &key).await;
    let secs: i64 = sqlx::query_scalar(
        "select extract(epoch from locked_until - now())::bigint from sotun.auth_lockouts where key = $1",
    )
    .bind(&key)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert!((1100..=1200).contains(&secs), "escalated lock was {secs}s");

    // expiry lets the right password in again, and success clears the row
    sqlx::query(
        "update sotun.auth_lockouts set locked_until = now() - interval '1 second' where key = $1",
    )
    .bind(&key)
    .execute(&h.pool)
    .await
    .unwrap();
    assert_eq!(login(&h, &a.email, PASSWORD, peer).await, StatusCode::OK);
    let left: i64 = sqlx::query_scalar("select count(*) from sotun.auth_lockouts where key = $1")
        .bind(&key)
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}
