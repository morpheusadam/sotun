//! `POST /api/v1/auth/password` through the real router.
mod common;

use axum::http::{Method, StatusCode};
use common::{PASSWORD, uniq};
use serde_json::json;

#[tokio::test]
async fn a_password_change_needs_the_old_one_and_ends_the_other_sessions() {
    let Some(h) = harness!() else { return };
    let email = format!("pw-{}@example.com", uniq());
    let user = sotun_auth::service::signup(&h.pool, &email, PASSWORD, "pw")
        .await
        .expect("signup");
    let open = || sotun_auth::service::open_session(&h.pool, user.id, None, None);
    let mine = open().await.expect("session");
    let other = open().await.expect("session");
    let path = "/api/v1/auth/password";
    let body = |old: &str, new: &str| json!({ "current_password": old, "new_password": new });

    let (s, _, v) = h
        .send(
            Method::POST,
            path,
            Some(&mine),
            &[],
            Some(body("wrong", "another long phrase 42")),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert!(v.to_string().contains("auth.wrong_password"), "{v}");
    let (s, _, v) = h
        .send(
            Method::POST,
            path,
            Some(&mine),
            &[],
            Some(body(PASSWORD, "short")),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");

    let (s, _, v) = h
        .send(
            Method::POST,
            path,
            Some(&mine),
            &[],
            Some(body(PASSWORD, "another long phrase 42")),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");

    let me = "/api/v1/auth/me";
    let (s, _, _) = h.send(Method::GET, me, Some(&mine), &[], None).await;
    assert_eq!(s, StatusCode::OK, "the caller stays signed in");
    let (s, _, _) = h.send(Method::GET, me, Some(&other), &[], None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "other sessions end");
    let login = |pw: &'static str| sotun_auth::service::login(&h.pool, &email, pw, None, None);
    assert!(login(PASSWORD).await.is_err(), "the old password is gone");
    assert!(login("another long phrase 42").await.is_ok());

    let (_, api_token) = sotun_auth::service::create_api_token(&h.pool, user.id, "t", None, None)
        .await
        .expect("token");
    let (s, _, v) = h
        .send(
            Method::POST,
            path,
            Some(&api_token),
            &[],
            Some(body("another long phrase 42", "a third long phrase 7")),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
}
