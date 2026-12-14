//! G11: workspaces listed in SOTUN_PUBLIC_TENANTS accept credential-less REST calls; policies still decide.
mod common;

use axum::http::{Method, StatusCode};
use common::Harness;
use serde_json::json;
use std::path::PathBuf;

#[tokio::test]
async fn anonymous_door_is_opt_in_and_policies_still_apply() {
    let apps = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pubapps");
    let Some(h) = Harness::with_apps(apps).await else {
        common::skip(module_path!());
        return;
    };
    let a = h.actor("pubdoor").await;
    let url = Harness::url(&a, "board/note");
    let (s, _, _) = h
        .send(
            Method::POST,
            &url,
            Some(&a.token),
            &[],
            Some(json!({ "title": "hello" })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);

    // not listed: 401 as before
    sotun_tenancy::set_public_tenants("");
    let (s, _, _) = h.send(Method::GET, &url, None, &[], None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // listed: anonymous may read (policy says anyone) but not write
    sotun_tenancy::set_public_tenants(&a.slug);
    let (s, _, body) = h.send(Method::GET, &url, None, &[], None).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    let (s, _, _) = h
        .send(Method::POST, &url, None, &[], Some(json!({ "title": "x" })))
        .await;
    assert!(
        s == StatusCode::UNAUTHORIZED || s == StatusCode::FORBIDDEN,
        "{s}"
    );

    // the capability door answers anonymous callers the same way
    let cap = format!("/api/v1/t/{}/cap/board.note.list", a.slug);
    let (s, _, body) = h.send(Method::POST, &cap, None, &[], Some(json!({}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");

    // D-LIST-ETAG: anonymous list answers carry an ETag; revalidating gives an empty 304
    let (s, hd, _) = h.send(Method::POST, &cap, None, &[], Some(json!({}))).await;
    assert_eq!(s, StatusCode::OK);
    let etag = hd
        .get("etag")
        .expect("etag header")
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(hd.get("cache-control").unwrap(), "no-cache");
    let (s, _, _) = h
        .send(
            Method::POST,
            &cap,
            None,
            &[("if-none-match", &etag)],
            Some(json!({})),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_MODIFIED);
    // a signed-in caller never gets the cache headers
    let (_, hd, _) = h
        .send(Method::POST, &cap, Some(&a.token), &[], Some(json!({})))
        .await;
    assert!(hd.get("etag").is_none());
    // a wrong credential is still 401, never downgraded to anonymous
    let (s, _, _) = h
        .send(Method::GET, &url, Some("stn_wrong"), &[], None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    // an unknown public slug is 404
    sotun_tenancy::set_public_tenants("no-such-ws-xyz");
    let (s, _, _) = h
        .send(
            Method::GET,
            "/api/v1/t/no-such-ws-xyz/board/note",
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    sotun_tenancy::set_public_tenants("");
}
