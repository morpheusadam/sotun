//! REST + store against a real Postgres: CRUD, optimistic concurrency, paging, filters, archive.
mod common;

use axum::http::{Method, StatusCode};
use common::{Harness, uniq};
use serde_json::{Value, json};

#[tokio::test]
async fn create_get_update_delete_restore_round_trip() {
    let Some(h) = harness!() else { return };
    let a = h.actor("crud").await;
    let c = h.customer(&a, "Ada").await;
    assert_eq!(c["version"], 1);
    let id = c["id"].as_str().unwrap().to_string();

    let (s, got) = h
        .get(&a, &Harness::url(&a, &format!("shop/customer/{id}")))
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(got["name"], "Ada");

    let (s, upd) = h
        .patch(&a, "customer", &id, 1, json!({ "name": "Ada L." }))
        .await;
    assert_eq!(s, StatusCode::OK, "{upd}");
    assert_eq!(upd["version"], 2);
    assert_eq!(upd["name"], "Ada L.");

    let (s, _, _) = h
        .send(
            Method::DELETE,
            &Harness::url(&a, &format!("shop/customer/{id}")),
            Some(&a.token),
            &[("if-match", "\"2\"")],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    // archived: gone from the default list, still readable with include_archived
    let (_, list) = h.get(&a, &Harness::url(&a, "shop/customer")).await;
    assert!(
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["id"] != json!(id))
    );
    let (_, list) = h
        .get(&a, &Harness::url(&a, "shop/customer?include_archived=true"))
        .await;
    assert!(
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == json!(id))
    );

    let (s, _, restored) = h
        .send(
            Method::POST,
            &Harness::url(&a, &format!("shop/customer/{id}/restore")),
            Some(&a.token),
            &[],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{restored}");
    let (_, list) = h.get(&a, &Harness::url(&a, "shop/customer")).await;
    assert!(
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == json!(id))
    );
}

#[tokio::test]
async fn a_stale_version_is_a_412_with_the_current_version() {
    let Some(h) = harness!() else { return };
    let a = h.actor("ver").await;
    let c = h.customer(&a, "Bo").await;
    let id = c["id"].as_str().unwrap();
    let (s, _) = h
        .patch(&a, "customer", id, 1, json!({ "name": "Bo 2" }))
        .await;
    assert_eq!(s, StatusCode::OK);
    // the second writer still holds version 1
    let (s, err) = h
        .patch(&a, "customer", id, 1, json!({ "name": "Bo 3" }))
        .await;
    assert_eq!(s, StatusCode::PRECONDITION_FAILED, "{err}");
    assert_eq!(err["code"], "record.version_conflict");
    assert!(
        err.to_string().contains('2'),
        "the current version is named: {err}"
    );
    // and nothing was overwritten
    let (_, now) = h
        .get(&a, &Harness::url(&a, &format!("shop/customer/{id}")))
        .await;
    assert_eq!(now["name"], "Bo 2");
    // a write without a version is refused up front
    let (s, _, err) = h
        .send(
            Method::PATCH,
            &Harness::url(&a, &format!("shop/customer/{id}")),
            Some(&a.token),
            &[],
            Some(json!({ "name": "x" })),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
}

#[tokio::test]
async fn delete_needs_the_current_version_too() {
    let Some(h) = harness!() else { return };
    let a = h.actor("delv").await;
    let c = h.customer(&a, "Cy").await;
    let id = c["id"].as_str().unwrap();
    let (s, _, err) = h
        .send(
            Method::DELETE,
            &Harness::url(&a, &format!("shop/customer/{id}")),
            Some(&a.token),
            &[("if-match", "\"9\"")],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::PRECONDITION_FAILED, "{err}");
    assert_eq!(err["code"], "record.version_conflict");
}

#[tokio::test]
async fn validation_errors_list_every_problem_with_a_path() {
    let Some(h) = harness!() else { return };
    let a = h.actor("val").await;
    let (s, err) = h
        .create(
            &a,
            "customer",
            json!({ "email": "nope", "credit_limit": "-1" }),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    let paths: Vec<&str> = err["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    for p in ["/fields/name", "/fields/email", "/fields/credit_limit"] {
        assert!(paths.contains(&p), "{p} missing in {paths:?}");
    }
}

#[tokio::test]
async fn unique_fields_conflict_inside_a_tenant_but_not_across_tenants() {
    let Some(h) = harness!() else { return };
    let a = h.actor("uqa").await;
    let b = h.actor("uqb").await;
    let email = format!("same-{}@example.com", uniq());
    h.create_ok(&a, "customer", json!({ "name": "A", "email": email }))
        .await;
    let (s, err) = h
        .create(&a, "customer", json!({ "name": "A2", "email": email }))
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["code"], "conflict.duplicate");
    // the other workspace may use the same address
    h.create_ok(&b, "customer", json!({ "name": "B", "email": email }))
        .await;
}

#[tokio::test]
async fn cursor_paging_visits_every_row_once_in_order() {
    let Some(h) = harness!() else { return };
    let a = h.actor("page").await;
    for i in 0..7 {
        h.create_ok(&a, "tag", json!({ "name": format!("tag-{i:02}") }))
            .await;
    }
    let mut seen: Vec<String> = vec![];
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let mut url = Harness::url(&a, "shop/tag?limit=3&sort=name");
        if let Some(c) = &cursor {
            url.push_str(&format!("&cursor={}", c));
        }
        let (s, page) = h.get(&a, &url).await;
        assert_eq!(s, StatusCode::OK, "{page}");
        let items = page["items"].as_array().unwrap();
        assert!(items.len() <= 3);
        seen.extend(
            items
                .iter()
                .map(|r| r["name"].as_str().unwrap().to_string()),
        );
        pages += 1;
        match page["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_string()),
            None => break,
        }
        assert!(pages < 10, "paging does not terminate");
    }
    assert_eq!(pages, 3);
    let expected: Vec<String> = (0..7).map(|i| format!("tag-{i:02}")).collect();
    assert_eq!(seen, expected);
}

#[tokio::test]
async fn the_page_size_is_capped_and_a_bad_cursor_is_refused() {
    let Some(h) = harness!() else { return };
    let a = h.actor("cap").await;
    h.create_ok(&a, "tag", json!({ "name": "only" })).await;
    let (s, page) = h.get(&a, &Harness::url(&a, "shop/tag?limit=100000")).await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let (s, err) = h
        .get(&a, &Harness::url(&a, "shop/tag?cursor=not-a-cursor"))
        .await;
    assert!(s.is_client_error(), "{s} {err}");
}

#[tokio::test]
async fn filters_run_in_the_database_and_hostile_ones_are_rejected() {
    let Some(h) = harness!() else { return };
    let a = h.actor("flt").await;
    let c = h.customer(&a, "Dee").await;
    let cid = c["id"].as_str().unwrap();
    let mk = |n: &str, sub: &str| json!({ "number": format!("{n}-{}", uniq()), "customer": cid, "subtotal": sub });
    h.create_ok(&a, "order", mk("A", "10.00")).await;
    h.create_ok(&a, "order", mk("B", "25.50")).await;
    h.create_ok(&a, "order", mk("C", "99.99")).await;
    let q = |f: Value| format!("shop/order?filter={}", urlenc(&f.to_string()));
    let (s, r) = h
        .get(
            &a,
            &Harness::url(&a, &q(json!({ "subtotal": { "gte": "25.50" } }))),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["items"].as_array().unwrap().len(), 2);
    let (_, r) = h
        .get(
            &a,
            &Harness::url(&a, &q(json!({ "number": { "like": "B-%" } }))),
        )
        .await;
    assert_eq!(r["items"].as_array().unwrap().len(), 1);
    // injection attempts are plain values or plain errors, never executed
    let (s, r) = h
        .get(
            &a,
            &Harness::url(&a, &q(json!({ "number": "x' or '1'='1" }))),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(r["items"].as_array().unwrap().is_empty());
    let (s, r) = h
        .get(
            &a,
            &Harness::url(&a, &q(json!({ "number\"; drop table x; --": "1" }))),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{r}");
    let (s, r) = h
        .get(&a, &Harness::url(&a, "shop/order?filter=%7Bnot-json"))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{r}");
    // and the table is still there
    let (s, r) = h.get(&a, &Harness::url(&a, "shop/order")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(r["items"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn a_referenced_customer_cannot_be_hard_deleted_but_a_tag_can() {
    let Some(h) = harness!() else { return };
    let a = h.actor("fk").await;
    let c = h.customer(&a, "Eve").await;
    let cid = c["id"].as_str().unwrap();
    h.create_ok(
        &a,
        "order",
        json!({ "number": format!("F-{}", uniq()), "customer": cid }),
    )
    .await;
    // customer archives (soft delete) fine even with orders
    let (s, _, _) = h
        .send(
            Method::DELETE,
            &Harness::url(&a, &format!("shop/customer/{cid}")),
            Some(&a.token),
            &[("if-match", "\"1\"")],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    // `tag` has `archive: false`: delete is a real delete
    let t = h
        .create_ok(&a, "tag", json!({ "name": format!("t-{}", uniq()) }))
        .await;
    let tid = t["id"].as_str().unwrap();
    let (s, _, _) = h
        .send(
            Method::DELETE,
            &Harness::url(&a, &format!("shop/tag/{tid}")),
            Some(&a.token),
            &[("if-match", "\"1\"")],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = h
        .get(&a, &Harness::url(&a, &format!("shop/tag/{tid}")))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn unknown_models_and_malformed_ids_are_clean_errors() {
    let Some(h) = harness!() else { return };
    let a = h.actor("nf").await;
    let (s, _) = h.get(&a, &Harness::url(&a, "shop/nothing")).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = h.get(&a, &Harness::url(&a, "nothing/customer")).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, e) = h
        .get(&a, &Harness::url(&a, "shop/customer/not-a-uuid"))
        .await;
    assert!(s.is_client_error(), "{s} {e}");
    let missing = uuid::Uuid::new_v4();
    let (s, e) = h
        .get(&a, &Harness::url(&a, &format!("shop/customer/{missing}")))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{e}");
    assert_eq!(e["code"], "record.not_found");
}

#[tokio::test]
async fn requests_without_a_valid_token_are_401() {
    let Some(h) = harness!() else { return };
    let a = h.actor("auth").await;
    let (s, _, _) = h
        .send(
            Method::GET,
            &Harness::url(&a, "shop/customer"),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _, _) = h
        .send(
            Method::GET,
            &Harness::url(&a, "shop/customer"),
            Some("stn_bogus"),
            &[],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

fn urlenc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}
