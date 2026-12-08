//! Owner protection, tenant quota and the audit read path.
mod common;
use axum::http::StatusCode;
use serde_json::json;
use sotun_types::Principal;

fn admin_of(a: &common::Actor, user_id: uuid::Uuid) -> Principal {
    Principal {
        user_id: Some(user_id),
        tenant_id: Some(a.tenant_id),
        roles: vec!["admin".into()],
        operator: false,
        ..Default::default()
    }
}

#[tokio::test]
async fn an_admin_cannot_mint_demote_or_remove_owners() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("own").await;
    let admin = h.member(&owner, "adm", &["admin"]).await;
    let p = admin_of(&owner, admin.user_id);
    let svc = |e: sotun_types::Error| e.status;

    // invite as owner
    let r =
        sotun_tenancy::service::invite(&h.pool, &p, "x@example.com", vec!["owner".into()]).await;
    assert_eq!(r.map_err(svc).unwrap_err(), 403);
    // promote self to owner
    let r =
        sotun_tenancy::service::set_roles(&h.pool, &p, admin.user_id, vec!["owner".into()]).await;
    assert_eq!(r.map_err(svc).unwrap_err(), 403);
    // demote the owner
    let r =
        sotun_tenancy::service::set_roles(&h.pool, &p, owner.user_id, vec!["member".into()]).await;
    assert_eq!(r.map_err(svc).unwrap_err(), 403);
    // remove the owner
    let r = sotun_tenancy::service::remove_member(&h.pool, &p, owner.user_id).await;
    assert_eq!(r.map_err(svc).unwrap_err(), 403);
    // an admin can still manage ordinary members
    let m = h.member(&owner, "mem", &["member"]).await;
    sotun_tenancy::service::set_roles(&h.pool, &p, m.user_id, vec!["admin".into()])
        .await
        .expect("admin manages non-owners");
}

#[tokio::test]
async fn the_tenant_quota_caps_workspace_creation() {
    let Some(h) = harness!() else { return };
    let a = h.actor("quota").await;
    let slug = format!("q2-{}", common::uniq());
    let r = sotun_tenancy::service::create_tenant(&h.pool, a.user_id, &slug, "second", 1).await;
    assert_eq!(r.map_err(|e| e.status).unwrap_err(), 403);
    let slug = format!("q3-{}", common::uniq());
    sotun_tenancy::service::create_tenant(&h.pool, a.user_id, &slug, "second", 2)
        .await
        .expect("under the cap");
}

#[tokio::test]
async fn a_new_signup_is_never_an_operator() {
    let Some(h) = harness!() else { return };
    let a = h.actor("op").await;
    let u = sotun_auth::service::set_operator(&h.pool, &a.email, true)
        .await
        .unwrap();
    assert!(u.is_operator);
    let u = sotun_auth::service::set_operator(&h.pool, &a.email, false)
        .await
        .unwrap();
    assert!(!u.is_operator);
    let fresh = h.actor("fresh").await;
    let ops = sotun_auth::service::list_operators(&h.pool).await.unwrap();
    assert!(ops.iter().all(|o| o.id != fresh.user_id));
}

#[tokio::test]
async fn the_audit_log_can_be_read_by_an_admin_only() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("aud").await;
    h.customer(&owner, "audited").await;
    let member = h.member(&owner, "plain", &["member"]).await;
    let (s, v) = h
        .call(&owner, "sotun.audit.list", json!({ "limit": 5 }))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["items"].is_array(), "{v}");
    let (s, _) = h.call(&member, "sotun.audit.list", json!({})).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}
