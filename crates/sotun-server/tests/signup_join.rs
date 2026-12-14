//! G1: a sign-up joins the workspace listed in sotun.signup_defaults with the configured role.
mod common;

use axum::http::{Method, StatusCode};
use common::Harness;
use serde_json::json;

#[tokio::test]
async fn signup_joins_default_workspace_with_role() {
    let Some(h) = Harness::new().await else {
        common::skip(module_path!());
        return;
    };
    let a = h.actor("sjoin").await;
    sqlx::query("insert into sotun.signup_defaults (slug, roles) values ($1, array['customer'])")
        .bind(&a.slug)
        .execute(&h.owner)
        .await
        .unwrap();
    let email = format!("c-{}@example.test", common::uniq());
    let (s, _, body) = h
        .send(
            Method::POST,
            "/api/v1/auth/signup",
            None,
            &[],
            Some(json!({ "email": email, "password": "correct-horse-battery-1", "display_name": "Cust" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let uid: uuid::Uuid = body["user"]["id"].as_str().unwrap().parse().unwrap();
    let mut tx = sotun_db::begin_scoped(&h.pool, Some(uid), None)
        .await
        .unwrap();
    let (roles,): (Vec<String>,) =
        sqlx::query_as("select roles from sotun.memberships where user_id = $1")
            .bind(uid)
            .fetch_one(tx.conn())
            .await
            .unwrap();
    drop(tx);
    assert_eq!(roles, vec!["customer".to_string()]);
    sqlx::query("delete from sotun.signup_defaults where slug = $1")
        .bind(&a.slug)
        .execute(&h.owner)
        .await
        .unwrap();
    // without a row, a new sign-up joins nothing
    let (s, _, body) = h
        .send(
            Method::POST,
            "/api/v1/auth/signup",
            None,
            &[],
            Some(json!({ "email": format!("d-{}@example.test", common::uniq()), "password": "correct-horse-battery-1", "display_name": "D" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let uid2: uuid::Uuid = body["user"]["id"].as_str().unwrap().parse().unwrap();
    let mut tx = sotun_db::begin_scoped(&h.pool, Some(uid2), None)
        .await
        .unwrap();
    let (n,): (i64,) = sqlx::query_as("select count(*) from sotun.memberships where user_id = $1")
        .bind(uid2)
        .fetch_one(tx.conn())
        .await
        .unwrap();
    drop(tx);
    assert_eq!(n, 0);
}
