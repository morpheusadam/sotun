//! A signed-in person changes their own name and e-mail, and a read-only API token cannot write.
mod common;

use axum::http::{Method, StatusCode};
use serde_json::json;

#[tokio::test]
async fn own_profile_needs_the_current_password() {
    let Some(h) = common::Harness::new().await else {
        return common::skip("own_profile_needs_the_current_password");
    };
    let a = h.actor("profile").await;
    let other = h.actor("profile-other").await;
    let pw = common::PASSWORD;
    let (session, _) = sotun_auth::service::login(&h.pool, &a.email, pw, None, None)
        .await
        .unwrap();
    let email = format!("new-{}@example.test", common::uniq());
    let patch = |email: &str, password: &str| json!({ "email": email, "display_name": "New Name", "current_password": password });
    let send = async |body| {
        h.send(
            Method::PATCH,
            "/api/v1/auth/me",
            Some(&session),
            &[],
            Some(body),
        )
        .await
    };

    let (status, _, _) = send(patch(&email, "not-the-password")).await;
    assert!(status.is_client_error());
    let (status, _, _) = send(patch(&other.email, pw)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _, body) = send(patch(&email, pw)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (_, me) = h.get(&a, "/api/v1/auth/me").await;
    assert_eq!(me["user"]["email"], email);
    assert_eq!(me["user"]["display_name"], "New Name");
    assert_eq!(me["features"], json!(["profile", "token_read_only"]));
}

#[tokio::test]
async fn a_read_only_token_reads_and_never_writes() {
    let Some(h) = common::Harness::new().await else {
        return common::skip("a_read_only_token_reads_and_never_writes");
    };
    let a = h.actor("readonly").await;
    let (_, token) = sotun_auth::service::create_api_token_scoped(
        &h.pool,
        a.user_id,
        "look",
        Some(a.tenant_id),
        Some(1),
        true,
    )
    .await
    .unwrap();
    let user = sotun_auth::service::resolve_bearer(&h.pool, &token)
        .await
        .unwrap();
    assert!(user.principal().read_only);
    let (status, _, body) = h
        .send(
            Method::POST,
            "/api/v1/tenants",
            Some(&token),
            &[],
            Some(json!({ "slug": "x", "name": "x" })),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "auth.token_read_only", "{body}");
    let (status, _, _) = h
        .send(Method::GET, "/api/v1/auth/me", Some(&token), &[], None)
        .await;
    assert_eq!(status, StatusCode::OK);

    // through the kernel: a query runs, a command is refused
    let looker = common::Actor {
        token,
        slug: a.slug.clone(),
        email: a.email.clone(),
        ..a
    };
    let (status, body) = h.call(&looker, "sotun.audit.list", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = h
        .call(
            &looker,
            "sotun.member.set_roles",
            json!({ "user_id": looker.user_id, "roles": ["owner"] }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "auth.token_read_only", "{body}");
}
