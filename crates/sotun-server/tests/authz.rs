//! Roles, policies and field masks as enforced over REST (policies from the shop fixture).
mod common;

use axum::http::{Method, StatusCode};
use common::Harness;
use serde_json::json;

#[tokio::test]
async fn a_plain_member_can_write_orders_but_not_delete_or_see_secret_notes() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("azo").await;
    let m = h.member(&owner, "azm", &["member"]).await;
    // owner creates a customer with a secret note
    let c = h
        .create_ok(
            &owner,
            "customer",
            json!({ "name": "S", "secret_note": "hush" }),
        )
        .await;
    assert_eq!(c["secret_note"], "hush");
    let id = c["id"].as_str().unwrap();
    // the member's read is masked
    let (s, got) = h
        .get(&m, &Harness::url(&m, &format!("shop/customer/{id}")))
        .await;
    assert_eq!(s, StatusCode::OK, "{got}");
    assert!(
        got.get("secret_note").is_none_or(|v| v.is_null()),
        "masked for member: {got}"
    );
    let (_, list) = h.get(&m, &Harness::url(&m, "shop/customer")).await;
    assert!(!list.to_string().contains("hush"), "{list}");
    // and cannot write the masked field
    let (s, err) = h
        .patch(&m, "customer", id, 1, json!({ "secret_note": "mine" }))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{err}");
    // members may update, not delete
    let (s, _) = h
        .patch(&m, "customer", id, 1, json!({ "name": "S2" }))
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, err, _) = {
        let (s, _, v) = h
            .send(
                Method::DELETE,
                &Harness::url(&m, &format!("shop/customer/{id}")),
                Some(&m.token),
                &[("if-match", "\"2\"")],
                None,
            )
            .await;
        (s, v, ())
    };
    assert_eq!(s, StatusCode::FORBIDDEN, "{err}");
}

#[tokio::test]
async fn a_forbid_rule_beats_a_permit_and_the_owner_is_not_exempt_from_nothing() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("azf").await;
    let intern = h.member(&owner, "azi", &["member", "shop.intern"]).await;
    let manager = h.member(&owner, "azg", &["member", "shop.manager"]).await;
    let c = h.customer(&owner, "T").await;
    let id = c["id"].as_str().unwrap();
    let del = |a: &common::Actor, v: &str| {
        let a = a.clone();
        let h = &h;
        let url = Harness::url(&a, &format!("shop/customer/{id}"));
        let v = v.to_string();
        async move {
            h.send(
                Method::DELETE,
                &url,
                Some(&a.token),
                &[("if-match", &v)],
                None,
            )
            .await
            .0
        }
    };
    assert_eq!(
        del(&intern, "\"1\"").await,
        StatusCode::FORBIDDEN,
        "forbid wins over any permit"
    );
    assert_eq!(
        del(&manager, "\"1\"").await,
        StatusCode::OK,
        "shop.manager has shop.*"
    );
}

#[tokio::test]
async fn a_member_cannot_call_capabilities_the_policy_does_not_grant() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("azc").await;
    let m = h.member(&owner, "azd", &["member"]).await;
    let c = h.customer(&owner, "U").await;
    let o = h
        .create_ok(
            &owner,
            "order",
            json!({ "number": "Z-1", "customer": c["id"], "subtotal": "5.00" }),
        )
        .await;
    // members may place orders (granted) but not pay or cancel them (not granted)
    let (s, v) = h
        .call(&m, "shop.order.pay", json!({ "id": o["id"], "version": 1 }))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    let (s, v) = h
        .call(
            &m,
            "shop.order.place",
            json!({ "id": o["id"], "version": 1 }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // reports are granted to members
    let (s, v) = h.call(&m, "shop.report.sales_by_status", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn a_user_who_left_the_workspace_loses_access_at_once() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("azr").await;
    let m = h.member(&owner, "azs", &["member"]).await;
    let (s, _) = h.get(&m, &Harness::url(&m, "shop/customer")).await;
    assert_eq!(s, StatusCode::OK);
    let p = sotun_types::Principal {
        user_id: Some(owner.user_id),
        tenant_id: Some(owner.tenant_id),
        roles: vec!["owner".into()],
        operator: false,
        ..Default::default()
    };
    sotun_tenancy::service::remove_member(&h.pool, &p, m.user_id)
        .await
        .expect("remove");
    let (s, v) = h.get(&m, &Harness::url(&m, "shop/customer")).await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND || s == StatusCode::UNAUTHORIZED,
        "{s} {v}"
    );
}
