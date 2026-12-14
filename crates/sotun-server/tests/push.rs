//! D-PUSH (DP App G5): device token registry is per user, and the push channel reaches only the user's devices.
mod common;

use axum::http::{Method, StatusCode};
use common::Harness;
use serde_json::json;
use sotun_notify::push::{LocalPush, PushNotifier, PushProvider, provider_from};
use sotun_notify::{Notification, Notifier};
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn devices_are_private_and_push_reaches_only_own_devices() {
    let Some(h) = Harness::new().await else {
        common::skip(module_path!());
        return;
    };
    let a = h.actor("pusha").await;
    let b = h.member(&a, "pushb", &["member"]).await;
    let url = Harness::url(&a, "push/devices");

    // anonymous and malformed calls are refused
    let (s, _, _) = h
        .send(
            Method::POST,
            &url,
            None,
            &[],
            Some(json!({ "token": "tok-aaaaaaaa", "platform": "android" })),
        )
        .await;
    assert!(
        s == StatusCode::UNAUTHORIZED || s == StatusCode::FORBIDDEN,
        "{s}"
    );
    let (s, _, _) = h
        .send(
            Method::POST,
            &url,
            Some(&a.token),
            &[],
            Some(json!({ "token": "short", "platform": "android" })),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // register is idempotent per token
    let body = json!({ "token": "tok-aaaaaaaa", "platform": "android" });
    let (s, _, v1) = h
        .send(Method::POST, &url, Some(&a.token), &[], Some(body.clone()))
        .await;
    assert_eq!(s, StatusCode::OK, "{v1}");
    let (_, _, v2) = h
        .send(Method::POST, &url, Some(&a.token), &[], Some(body))
        .await;
    assert_eq!(v1["id"], v2["id"]);
    let (s, _, _) = h
        .send(
            Method::POST,
            &url,
            Some(&b.token),
            &[],
            Some(json!({ "token": "tok-bbbbbbbb", "platform": "android" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK);

    // each user sees only their own device
    let (_, va) = h.get(&a, &url).await;
    assert_eq!(va["items"].as_array().unwrap().len(), 1, "{va}");
    let (_, vb) = h.get(&b, &url).await;
    assert_eq!(vb["items"].as_array().unwrap().len(), 1, "{vb}");
    assert_ne!(va["items"][0]["id"], vb["items"][0]["id"]);

    // push: user a has one device, b has one; a notification for a reaches 1 token only
    let local = Arc::new(LocalPush::default());
    let prov: Arc<dyn PushProvider> = local.clone();
    let n = PushNotifier::new(h.pool.clone(), prov);
    let note = |user| Notification {
        id: uuid::Uuid::now_v7(),
        tenant_id: a.tenant_id,
        user_id: user,
        channel: "push".into(),
        title: "t".into(),
        body: "b".into(),
        data: json!({}),
        read_at: None,
        created_at: time::OffsetDateTime::now_utc(),
    };
    n.send(&note(Some(a.user_id))).await.unwrap();
    assert_eq!(local.sent.load(Ordering::Relaxed), 1);
    n.send(&note(None)).await.unwrap(); // broadcast rows are inbox only
    assert_eq!(local.sent.load(Ordering::Relaxed), 1);

    // delete own device; another user's id is a no-op
    let id = va["items"][0]["id"].as_str().unwrap();
    let (s, _, _) = h
        .send(
            Method::DELETE,
            &format!("{url}/{id}"),
            Some(&b.token),
            &[],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (_, va) = h.get(&a, &url).await;
    assert_eq!(
        va["items"].as_array().unwrap().len(),
        1,
        "b must not delete a's device"
    );
    let (s, _, _) = h
        .send(
            Method::DELETE,
            &format!("{url}/{id}"),
            Some(&a.token),
            &[],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (_, va) = h.get(&a, &url).await;
    assert!(va["items"].as_array().unwrap().is_empty());
}

#[test]
fn provider_env_rules() {
    assert!(provider_from(None).unwrap().is_none());
    assert!(provider_from(Some("  ")).unwrap().is_none());
    assert_eq!(
        provider_from(Some("local")).unwrap().unwrap().name(),
        "local"
    );
    assert_eq!(provider_from(Some("fcm")).unwrap().unwrap().name(), "fcm");
    assert!(provider_from(Some("apns")).is_err());
}
