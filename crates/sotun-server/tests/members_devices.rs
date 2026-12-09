//! D-MEMBER / D-DEVICE: member management and the caller's devices through the kernel.
mod common;

use axum::http::{Method, StatusCode};
use common::{Harness, PASSWORD};
use serde_json::{Value, json};

#[tokio::test]
async fn a_switched_off_member_is_locked_out_and_can_come_back() {
    let Some(env) = Harness::new().await else {
        return;
    };
    let owner = env.actor("own").await;
    let bob = env.member(&owner, "bob", &["member"]).await;

    let (s, v) = env.call(&bob, "sotun.member.list", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["items"].as_array().unwrap().len(), 2);

    let (s, v) = env
        .call(
            &bob,
            "sotun.member.set_active",
            json!({ "user_id": owner.user_id, "active": false }),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");

    let (s, v) = env
        .call(
            &owner,
            "sotun.member.set_active",
            json!({ "user_id": owner.user_id, "active": false }),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");

    let off = json!({ "user_id": bob.user_id, "active": false });
    let (s, v) = env.call(&owner, "sotun.member.set_active", off).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = env.call(&bob, "sotun.member.list", json!({})).await;
    assert_ne!(s, StatusCode::OK, "{v}");
    let (_, v) = env.call(&owner, "sotun.member.list", json!({})).await;
    let row = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["user_id"] == json!(bob.user_id))
        .unwrap();
    assert_eq!(row["active"], json!(false));

    let on = json!({ "user_id": bob.user_id, "active": true });
    let (s, v) = env.call(&owner, "sotun.member.set_active", on).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = env.call(&bob, "sotun.member.list", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");

    let (s, v) = env
        .call(
            &owner,
            "sotun.member.set_roles",
            json!({ "user_id": bob.user_id, "roles": ["admin"] }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = env
        .call(
            &owner,
            "sotun.member.remove",
            json!({ "user_id": bob.user_id }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, v) = env.call(&owner, "sotun.member.list", json!({})).await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn devices_are_the_callers_own_sessions() {
    let Some(env) = Harness::new().await else {
        return;
    };
    let owner = env.actor("dev").await;

    // An API token is not a device and may not look.
    let (s, v) = env.call(&owner, "sotun.device.list", json!({})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");

    let sign_in = || async {
        let (s, headers, v) = env
            .send(
                Method::POST,
                "/api/v1/auth/login",
                None,
                &[("user-agent", "TestBrowser/1.0")],
                Some(json!({ "email": owner.email, "password": PASSWORD })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let set = headers.get("set-cookie").unwrap().to_str().unwrap();
        set.split(';').next().unwrap().to_string()
    };
    let first = sign_in().await;
    let second = sign_in().await;
    let url = format!("/api/v1/t/{}/cap/", owner.slug);
    let call = |cookie: String, cap: &str, input: Value| {
        let path = format!("{url}{cap}");
        let env = &env;
        async move {
            let (s, _, v) = env
                .send(
                    Method::POST,
                    &path,
                    None,
                    &[("cookie", &cookie), ("x-sotun", "1")],
                    Some(input),
                )
                .await;
            (s, v)
        }
    };

    let (s, v) = call(first.clone(), "sotun.device.list", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{v}");
    assert_eq!(
        items.iter().filter(|d| d["current"] == json!(true)).count(),
        1
    );
    let other = items.iter().find(|d| d["current"] == json!(false)).unwrap();

    let (s, v) = call(
        first.clone(),
        "sotun.device.revoke",
        json!({ "id": other["id"] }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = call(second, "sotun.device.list", json!({})).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "{v}");
    let (_, v) = call(first, "sotun.device.list", json!({})).await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
}
