//! G15: /auth/me lists the caller's active tenant memberships with their roles.
mod common;

use axum::http::{Method, StatusCode};
use common::Harness;
use serde_json::json;

#[tokio::test]
async fn me_lists_memberships_with_roles() {
    let Some(h) = Harness::new().await else {
        common::skip(module_path!());
        return;
    };
    let a = h.actor("merole").await;
    sqlx::query("insert into sotun.signup_defaults (slug, roles) values ($1, array['customer'])")
        .bind(&a.slug)
        .execute(&h.owner)
        .await
        .unwrap();
    let (s, _, body) = h
        .send(
            Method::POST,
            "/api/v1/auth/signup",
            None,
            &[],
            Some(json!({ "email": format!("m-{}@example.test", common::uniq()), "password": "correct-horse-battery-1", "display_name": "M" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let tok = body["token"].as_str().unwrap().to_string();
    let (s, _, me) = h
        .send(Method::GET, "/api/v1/auth/me", Some(&tok), &[], None)
        .await;
    assert_eq!(s, StatusCode::OK, "{me}");
    let m = me["memberships"].as_array().expect("memberships array");
    assert_eq!(m.len(), 1, "{me}");
    assert_eq!(m[0]["slug"], a.slug.as_str());
    assert_eq!(m[0]["roles"], json!(["customer"]));
    assert!(me["user"]["id"].is_string(), "existing fields stay: {me}");
    sqlx::query("delete from sotun.signup_defaults where slug = $1")
        .bind(&a.slug)
        .execute(&h.owner)
        .await
        .unwrap();
}
