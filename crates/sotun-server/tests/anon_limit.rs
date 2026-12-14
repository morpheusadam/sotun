//! G14: credential-less writes are rate limited per client address (D-ANON-LIMIT).
mod common;

use axum::http::{Method, StatusCode};
use common::Harness;
use serde_json::json;
use std::path::PathBuf;

#[tokio::test]
async fn anonymous_writes_are_rate_limited_reads_are_not() {
    // SAFETY: set before the limiter is first used; this test binary has one test.
    unsafe { std::env::set_var("SOTUN_ANON_WRITES_PER_HOUR", "3") };
    let apps = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pubapps");
    let Some(h) = Harness::with_apps(apps).await else {
        common::skip(module_path!());
        return;
    };
    let a = h.actor("anonlimit").await;
    let url = Harness::url(&a, "board/note");
    sotun_tenancy::set_public_tenants(&a.slug);
    for i in 0..3 {
        let (s, _, _) = h
            .send(Method::POST, &url, None, &[], Some(json!({ "title": "x" })))
            .await;
        assert!(
            s == StatusCode::UNAUTHORIZED || s == StatusCode::FORBIDDEN,
            "call {i}: {s}"
        );
    }
    let (s, _, _) = h
        .send(Method::POST, &url, None, &[], Some(json!({ "title": "x" })))
        .await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    let cap = format!("/api/v1/t/{}/cap/board.note.create", a.slug);
    let (s, _, _) = h
        .send(Method::POST, &cap, None, &[], Some(json!({ "fields": {} })))
        .await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    // reads stay open
    let (s, _, _) = h.send(Method::GET, &url, None, &[], None).await;
    assert_eq!(s, StatusCode::OK);
    // a logged-in user is not limited
    let (s, _, _) = h
        .send(
            Method::POST,
            &url,
            Some(&a.token),
            &[],
            Some(json!({ "title": "ok" })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);
}
