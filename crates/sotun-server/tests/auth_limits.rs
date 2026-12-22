//! SEC-8 (rate limiter) and SEC-13e (API token lifetime) through the real router.
//!
//! Requests carry an explicit peer address (`ConnectInfo`), as in production. The limiter state
//! is per process, so every test uses its own addresses and emails.
mod common;
use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use common::{Harness, PASSWORD, uniq};
use serde_json::{Value, json};
use sotun_core::Config;
use sotun_server::{AppState, build_kernel, router};
use tower::ServiceExt;
use uuid::Uuid;

/// The router again, with `trust_proxy` set as the test needs it.
fn app(h: &Harness, trust_proxy: bool) -> Router {
    let cfg = Config {
        trust_proxy,
        ..h.cfg.clone()
    };
    let kernel = build_kernel(&cfg, &h.pool).expect("kernel");
    let mcp = sotun_mcp::McpServer::new(kernel.clone());
    router(AppState {
        pool: h.pool.clone(),
        cfg,
        kernel,
        mcp,
    })
}

async fn call(
    app: &Router,
    path: &str,
    peer: Option<&str>,
    xff: Option<&str>,
    bearer: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("content-type", "application/json");
    if let Some(x) = xff {
        b = b.header("x-forwarded-for", x);
    }
    if let Some(t) = bearer {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let mut req = b.body(Body::from(body.to_string())).unwrap();
    if let Some(p) = peer {
        let addr: SocketAddr = format!("{p}:4000").parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(addr));
    }
    let resp = app.clone().oneshot(req).await.expect("infallible");
    let (parts, body) = resp.into_parts();
    let bytes = axum::body::to_bytes(body, 1024 * 1024).await.unwrap();
    (
        parts.status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn signup(app: &Router, peer: Option<&str>, xff: Option<&str>) -> StatusCode {
    let email = format!("limit-{}@example.com", uniq());
    call(
        app,
        "/api/v1/auth/signup",
        peer,
        xff,
        None,
        json!({ "email": email, "password": PASSWORD, "display_name": "x" }),
    )
    .await
    .0
}

async fn login(app: &Router, peer: &str, email: &str, password: &str) -> StatusCode {
    call(
        app,
        "/api/v1/auth/login",
        Some(peer),
        None,
        None,
        json!({ "email": email, "password": password }),
    )
    .await
    .0
}

#[tokio::test]
async fn rotating_the_left_part_of_x_forwarded_for_does_not_bypass_the_signup_limit() {
    let Some(h) = harness!() else { return };
    let app = app(&h, true);
    // our proxy (peer 10.9.0.1) appends the address it saw: 203.0.113.50
    for i in 0..10 {
        let xff = format!("198.51.100.{}, 203.0.113.50", i + 1);
        let s = signup(&app, Some("10.9.0.1"), Some(&xff)).await;
        assert_eq!(s, StatusCode::OK, "signup {i} must be admitted");
    }
    let s = signup(&app, Some("10.9.0.1"), Some("192.0.2.200, 203.0.113.50")).await;
    assert_eq!(
        s,
        StatusCode::TOO_MANY_REQUESTS,
        "11th from the same real client"
    );
    // another real client behind the same proxy is not affected
    let s = signup(&app, Some("10.9.0.1"), Some("6.6.6.6, 203.0.113.51")).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn the_header_is_ignored_when_the_proxy_is_not_trusted() {
    let Some(h) = harness!() else { return };
    let app = app(&h, false);
    for i in 0..10 {
        let xff = format!("198.51.100.{}", i + 1);
        assert_eq!(
            signup(&app, Some("10.9.0.2"), Some(&xff)).await,
            StatusCode::OK
        );
    }
    assert_eq!(
        signup(&app, Some("10.9.0.2"), Some("192.0.2.99")).await,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn a_signup_without_a_known_address_is_limited_too() {
    let Some(h) = harness!() else { return };
    let app = app(&h, false);
    let mut ok = 0;
    for _ in 0..12 {
        match signup(&app, None, None).await {
            StatusCode::OK => ok += 1,
            StatusCode::TOO_MANY_REQUESTS => {}
            other => panic!("unexpected {other}"),
        }
    }
    assert_eq!(ok, 10, "the shared `unknown` bucket allows 10 per hour");
}

#[tokio::test]
async fn an_attacker_cannot_lock_the_owner_out_from_another_address() {
    let Some(h) = harness!() else { return };
    let app = app(&h, false);
    let victim = h.actor("victim").await;
    for i in 0..10 {
        let s = login(&app, "198.51.100.77", &victim.email, "wrong-password-1").await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "guess {i}");
    }
    // the attacker's address is now blocked, however the email is spelled
    let shout = format!("  {} ", victim.email.to_uppercase());
    assert_eq!(
        login(&app, "198.51.100.77", &shout, "wrong-password-1").await,
        StatusCode::TOO_MANY_REQUESTS
    );
    // ... but the owner, from their own address, still gets in
    assert_eq!(
        login(&app, "203.0.113.77", &victim.email, PASSWORD).await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn parallel_guesses_cannot_overshoot_the_per_account_block() {
    let Some(h) = harness!() else { return };
    let app = app(&h, false);
    let victim = h.actor("racer").await;
    let mut tasks = vec![];
    for _ in 0..24 {
        let app = app.clone();
        let email = victim.email.clone();
        tasks.push(tokio::spawn(async move {
            login(&app, "198.51.100.88", &email, "wrong-password-1").await
        }));
    }
    let mut wrong = 0;
    for t in tasks {
        if t.await.unwrap() == StatusCode::UNAUTHORIZED {
            wrong += 1;
        }
    }
    assert_eq!(wrong, 10, "exactly the limit gets to verify a password");
}

#[tokio::test]
async fn a_huge_email_does_not_become_a_limiter_key() {
    let Some(h) = harness!() else { return };
    let app = app(&h, false);
    let big = format!("{}@example.com", "a".repeat(10_240));
    // a fresh peer per run: limiter rows live in the shared test database
    let peer = {
        let b = uuid::Uuid::new_v4().into_bytes();
        format!("10.{}.{}.{}", b[0], b[1], b[2].max(1))
    };
    for _ in 0..10 {
        let s = login(&app, &peer, &big, "x").await;
        assert_ne!(s, StatusCode::TOO_MANY_REQUESTS);
    }
    // every oversized value shares the `invalid` bucket: the 11th is refused
    let s = login(&app, &peer, &format!("b{big}"), "x").await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
}

async fn session_token(app: &Router, peer: &str, email: &str) -> String {
    let (s, v) = call(
        app,
        "/api/v1/auth/login",
        Some(peer),
        None,
        None,
        json!({ "email": email, "password": PASSWORD }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["token"].as_str().expect("session token").to_string()
}

#[tokio::test]
async fn api_tokens_default_to_90_days_and_never_exceed_a_year() {
    let Some(h) = harness!() else { return };
    let app = app(&h, false);
    let a = h.actor("tokens").await;
    let session = session_token(&app, "203.0.113.120", &a.email).await;
    let days_left = |id: String| {
        let owner = h.owner.clone();
        async move {
            sqlx::query_scalar::<_, f64>(
                "select extract(epoch from (expires_at - now()))::float8 / 86400 from sotun.api_tokens where id = $1",
            )
            .bind(Uuid::parse_str(&id).unwrap())
            .fetch_one(&owner)
            .await
            .expect("expires_at must be set")
        }
    };
    // no expiry given: 90 days
    let (s, v) = call(
        &app,
        "/api/v1/auth/tokens",
        Some("203.0.113.120"),
        None,
        Some(&session),
        json!({ "name": "default" }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let d = days_left(v["id"].as_str().unwrap().to_string()).await;
    assert!((d - 90.0).abs() < 0.1, "default lifetime was {d} days");
    // one year is the longest allowed
    let (s, v) = call(
        &app,
        "/api/v1/auth/tokens",
        Some("203.0.113.120"),
        None,
        Some(&session),
        json!({ "name": "year", "expires_in_days": 365 }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let d = days_left(v["id"].as_str().unwrap().to_string()).await;
    assert!((d - 365.0).abs() < 0.1, "{d}");
    for days in [366, 1000, 3650, 0, -5] {
        let (s, v) = call(
            &app,
            "/api/v1/auth/tokens",
            Some("203.0.113.120"),
            None,
            Some(&session),
            json!({ "name": "long", "expires_in_days": days }),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{days}: {v}");
        assert_eq!(v["errors"][0]["path"], "/expires_in_days", "{v}");
    }
}

#[tokio::test]
async fn an_ipv6_client_cannot_rotate_inside_its_own_64() {
    let Some(h) = harness!() else { return };
    let app = app(&h, false);
    // the same /64 is one client: ten signups, the eleventh from another address of it is refused
    for i in 0..10 {
        let peer = format!("[2001:db8:77:1::{:x}]", i + 1);
        assert_eq!(signup(&app, Some(&peer), None).await, StatusCode::OK, "{i}");
    }
    let s = signup(&app, Some("[2001:db8:77:1:aaaa:bbbb:cccc:dddd]"), None).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "same /64");
    // a different /64 is a different client
    assert_eq!(
        signup(&app, Some("[2001:db8:77:2::1]"), None).await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn an_ipv4_mapped_address_is_the_same_client_as_the_plain_one() {
    let Some(h) = harness!() else { return };
    let app = app(&h, false);
    for i in 0..5 {
        let peer = if i % 2 == 0 {
            "198.51.100.140".to_string()
        } else {
            "[::ffff:198.51.100.140]".to_string()
        };
        assert_eq!(signup(&app, Some(&peer), None).await, StatusCode::OK, "{i}");
    }
    for i in 0..5 {
        let peer = if i % 2 == 0 {
            "[::ffff:198.51.100.140]"
        } else {
            "198.51.100.140"
        };
        assert_eq!(signup(&app, Some(peer), None).await, StatusCode::OK, "{i}");
    }
    assert_eq!(
        signup(&app, Some("[::ffff:198.51.100.140]"), None).await,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn the_service_gives_every_token_an_expiry_whoever_asks() {
    let Some(h) = harness!() else { return };
    let a = h.actor("svc-token").await;
    let days_left = |id: Uuid| {
        let owner = h.owner.clone();
        async move {
            sqlx::query_scalar::<_, f64>(
                "select extract(epoch from (expires_at - now()))::float8 / 86400 from sotun.api_tokens where id = $1",
            )
            .bind(id)
            .fetch_one(&owner)
            .await
            .expect("expires_at must be set")
        }
    };
    // the CLI path calls the service directly, with no value: 90 days, never "forever"
    let (id, _) = sotun_auth::service::create_api_token(&h.pool, a.user_id, "cli", None, None)
        .await
        .unwrap();
    let d = days_left(id).await;
    assert!((d - 90.0).abs() < 0.1, "{d}");
    for days in [366, 3650, 0, -1] {
        let r = sotun_auth::service::create_api_token(&h.pool, a.user_id, "cli", None, Some(days))
            .await;
        let e = r.expect_err("out of range must be refused");
        assert_eq!(e.status, 422, "{days}");
    }
}
