//! `POST /api/v1/t/{slug}/members/{id}/password`: an admin sets a member's password.
mod common;

use axum::http::{Method, StatusCode};
use common::{Harness, PASSWORD};
use serde_json::json;

#[tokio::test]
async fn an_admin_resets_a_member_password_and_ends_their_sessions() {
    let Some(h) = Harness::new().await else {
        return;
    };
    let owner = h.actor("own").await;
    let bob = h.member(&owner, "bob", &["member"]).await;
    let session = sotun_auth::service::open_session(&h.pool, bob.user_id, None, None)
        .await
        .expect("session");
    let path = format!("/api/v1/t/{}/members/{}/password", owner.slug, bob.user_id);
    let new = json!({ "new_password": "a brand new phrase 77" });

    // a plain member may not reset anybody
    let own_path = format!(
        "/api/v1/t/{}/members/{}/password",
        owner.slug, owner.user_id
    );
    let (s, _, v) = h
        .send(
            Method::POST,
            &own_path,
            Some(&bob.token),
            &[],
            Some(new.clone()),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");

    // a too short password is refused
    let (s, _, v) = h
        .send(
            Method::POST,
            &path,
            Some(&owner.token),
            &[],
            Some(json!({ "new_password": "short" })),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");

    let (s, _, v) = h
        .send(
            Method::POST,
            &path,
            Some(&owner.token),
            &[],
            Some(new.clone()),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // bob's old login session is gone, and the new password signs him in
    let (s, _, _) = h
        .send(Method::GET, "/api/v1/tenants", Some(&session), &[], None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let login = |pw: &'static str| {
        let (pool, email) = (h.pool.clone(), bob.email.clone());
        async move { sotun_auth::service::login(&pool, &email, pw, None, None).await }
    };
    assert!(login("a brand new phrase 77").await.is_ok());
    assert!(login(PASSWORD).await.is_err());

    // nobody resets themselves this way
    let (s, _, v) = h
        .send(
            Method::POST,
            &own_path,
            Some(&owner.token),
            &[],
            Some(new.clone()),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");

    // a person who also belongs to a second workspace is not reset by this one
    let other = h.actor("oth").await;
    let inviter = sotun_types::Principal {
        user_id: Some(other.user_id),
        tenant_id: Some(other.tenant_id),
        roles: vec!["owner".into()],
        operator: false,
        ..Default::default()
    };
    let (_, clear) =
        sotun_tenancy::service::invite(&h.pool, &inviter, &bob.email, vec!["member".into()])
            .await
            .expect("invite");
    sotun_tenancy::service::accept_invite(&h.pool, bob.user_id, &clear)
        .await
        .expect("accept");
    let (s, _, v) = h
        .send(Method::POST, &path, Some(&owner.token), &[], Some(new))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(v.to_string().contains("tenant.shared_account"), "{v}");
}
