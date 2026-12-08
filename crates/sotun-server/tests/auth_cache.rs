//! The credential / membership cache (D-PERF-4) never outlives a revocation: logout, a revoked
//! token, a removed member, a disabled user and a changed membership take effect on the next
//! request, a cross-workspace request stays denied with a warm cache, and a change made by raw
//! SQL (another process) reaches the cache through `NOTIFY`.
mod common;
use axum::http::{Method, StatusCode};
use common::{Actor, Harness};
use std::time::{Duration, Instant};

/// Wait until the cache of the test database is live, so the checks below run against it
/// (a cold cache would pass them trivially).
async fn live(h: &Harness) {
    let c = sotun_auth::cache::for_pool(&h.pool).expect("cache on");
    let start = Instant::now();
    while !c.is_live() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the auth cache listener never connected"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn owner_principal(a: &Actor) -> sotun_types::Principal {
    sotun_types::Principal {
        user_id: Some(a.user_id),
        tenant_id: Some(a.tenant_id),
        roles: vec!["owner".into()],
        operator: false,
        ..Default::default()
    }
}

async fn status(h: &Harness, path: &str, token: &str) -> StatusCode {
    h.send(Method::GET, path, Some(token), &[], None).await.0
}

/// Poll until `path` answers `want` (raw-SQL changes arrive by notification, not in-process).
async fn eventually(h: &Harness, path: &str, token: &str, want: StatusCode) {
    let start = Instant::now();
    loop {
        let s = status(h, path, token).await;
        if s == want {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{path} still answers {s}, want {want}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_removed_member_loses_access_on_the_next_request() {
    let Some(h) = harness!() else { return };
    live(&h).await;
    let a = h.actor("acrm").await;
    let b = h.member(&a, "acrmb", &["member"]).await;
    let path = format!("/api/v1/t/{}", a.slug);
    for _ in 0..3 {
        assert_eq!(status(&h, &path, &b.token).await, StatusCode::OK);
    }
    sotun_tenancy::service::remove_member(&h.pool, &owner_principal(&a), b.user_id)
        .await
        .expect("remove");
    assert_eq!(status(&h, &path, &b.token).await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn logout_and_revoke_take_effect_on_the_next_request() {
    let Some(h) = harness!() else { return };
    live(&h).await;
    let a = h.actor("aclo").await;
    let sess = sotun_auth::service::open_session(&h.pool, a.user_id, None, None)
        .await
        .expect("session");
    for _ in 0..3 {
        assert_eq!(status(&h, "/api/v1/auth/me", &sess).await, StatusCode::OK);
    }
    sotun_auth::service::logout(&h.pool, &sess)
        .await
        .expect("logout");
    assert_eq!(
        status(&h, "/api/v1/auth/me", &sess).await,
        StatusCode::UNAUTHORIZED
    );

    let (id, tok) = sotun_auth::service::create_api_token(&h.pool, a.user_id, "rv", None, Some(1))
        .await
        .expect("token");
    for _ in 0..3 {
        assert_eq!(status(&h, "/api/v1/auth/me", &tok).await, StatusCode::OK);
    }
    sotun_auth::service::revoke_api_token(&h.pool, a.user_id, id)
        .await
        .expect("revoke");
    assert_eq!(
        status(&h, "/api/v1/auth/me", &tok).await,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn cross_workspace_access_and_the_token_pin_hold_with_a_warm_cache() {
    let Some(h) = harness!() else { return };
    live(&h).await;
    let a = h.actor("acxa").await;
    let c = h.actor("acxc").await;
    let own = format!("/api/v1/t/{}", c.slug);
    let other = format!("/api/v1/t/{}", a.slug);
    for _ in 0..3 {
        assert_eq!(status(&h, &own, &c.token).await, StatusCode::OK);
        assert_eq!(status(&h, &other, &c.token).await, StatusCode::NOT_FOUND);
    }
    // c joins a's workspace, but c's token is pinned to c's own workspace.
    let (_, clear) = sotun_tenancy::service::invite(
        &h.pool,
        &owner_principal(&a),
        &c.email,
        vec!["member".into()],
    )
    .await
    .expect("invite");
    sotun_tenancy::service::accept_invite(&h.pool, c.user_id, &clear)
        .await
        .expect("accept");
    for _ in 0..3 {
        let (s, _, v) = h.send(Method::GET, &other, Some(&c.token), &[], None).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
        assert_eq!(v["code"], "auth.token_tenant_mismatch", "{v}");
    }
}

#[tokio::test]
async fn raw_sql_changes_reach_the_cache_through_notify() {
    let Some(h) = harness!() else { return };
    live(&h).await;
    let a = h.actor("acna").await;
    let b = h.member(&a, "acnb", &["member"]).await;
    let path = format!("/api/v1/t/{}", a.slug);
    for _ in 0..3 {
        assert_eq!(status(&h, &path, &b.token).await, StatusCode::OK);
        assert_eq!(status(&h, &path, &a.token).await, StatusCode::OK);
    }
    // Another process disables b: no in-process invalidation happens here.
    sqlx::query("update sotun.users set disabled_at = now() where id = $1")
        .bind(b.user_id)
        .execute(&h.owner)
        .await
        .unwrap();
    eventually(&h, &path, &b.token, StatusCode::UNAUTHORIZED).await;
    // ... and revokes a's token.
    sqlx::query("update sotun.api_tokens set revoked_at = now() where user_id = $1")
        .bind(a.user_id)
        .execute(&h.owner)
        .await
        .unwrap();
    eventually(&h, &path, &a.token, StatusCode::UNAUTHORIZED).await;
}
