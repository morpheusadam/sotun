//! Parent links, roll-ups and `ref_where` against a real Postgres (the `ledger` fixture app).
mod common;
use axum::http::{Method, StatusCode};
use common::{Actor, Harness};
use serde_json::{Value, json};

fn path(a: &Actor, rest: &str) -> String {
    Harness::url(a, &format!("ledger/{rest}"))
}
async fn post(h: &Harness, a: &Actor, model: &str, body: Value) -> (StatusCode, Value) {
    let (s, _, v) = h
        .send(
            Method::POST,
            &path(a, model),
            Some(&a.token),
            &[],
            Some(body),
        )
        .await;
    (s, v)
}
async fn post_ok(h: &Harness, a: &Actor, model: &str, body: Value) -> Value {
    let (s, v) = post(h, a, model, body).await;
    assert_eq!(s, StatusCode::CREATED, "create {model}: {v}");
    v
}
fn id(v: &Value) -> String {
    v["id"].as_str().expect("id").to_string()
}
async fn get(h: &Harness, a: &Actor, model: &str, id: &str) -> Value {
    let (s, v) = h.get(a, &path(a, &format!("{model}/{id}"))).await;
    assert_eq!(s, StatusCode::OK, "get {model}: {v}");
    v
}
/// PATCH at the record's current version (roll-ups bump the parent's version).
async fn patch(h: &Harness, a: &Actor, model: &str, id: &str, body: Value) -> (StatusCode, Value) {
    let v = get(h, a, model, id).await["version"].to_string();
    let (s, _, r) = h
        .send(
            Method::PATCH,
            &path(a, &format!("{model}/{id}")),
            Some(&a.token),
            &[("if-match", &format!("\"{v}\""))],
            Some(body),
        )
        .await;
    (s, r)
}
async fn delete(h: &Harness, a: &Actor, model: &str, id: &str) -> (StatusCode, Value) {
    let v = get(h, a, model, id).await["version"].to_string();
    let (s, _, r) = h
        .send(
            Method::DELETE,
            &path(a, &format!("{model}/{id}")),
            Some(&a.token),
            &[("if-match", &format!("\"{v}\""))],
            None,
        )
        .await;
    (s, r)
}
async fn restore(h: &Harness, a: &Actor, model: &str, id: &str) -> (StatusCode, Value) {
    let (s, _, r) = h
        .send(
            Method::POST,
            &path(a, &format!("{model}/{id}/restore")),
            Some(&a.token),
            &[],
            None,
        )
        .await;
    (s, r)
}
async fn totals(h: &Harness, a: &Actor, entry: &str) -> (Value, Value) {
    let e = get(h, a, "entry", entry).await;
    (e["total"].clone(), e["line_count"].clone())
}
fn first_error(err: &Value) -> (&str, &str) {
    (
        err["errors"][0]["code"].as_str().unwrap_or(""),
        err["errors"][0]["path"].as_str().unwrap_or(""),
    )
}

#[tokio::test]
async fn roll_ups_follow_create_update_delete_and_restore() {
    let Some(h) = harness!() else { return };
    let a = h.actor("rollup").await;
    let e = id(&post_ok(&h, &a, "entry", json!({ "memo": "E1" })).await);
    let other = id(&post_ok(&h, &a, "entry", json!({ "memo": "E2" })).await);
    let l1 = id(&post_ok(&h, &a, "line", json!({ "entry": e, "amount": "10.10" })).await);
    let l2 = id(&post_ok(&h, &a, "line", json!({ "entry": e, "amount": "5.25" })).await);
    post_ok(
        &h,
        &a,
        "line",
        json!({ "entry": other, "amount": "100.00" }),
    )
    .await;
    assert_eq!(totals(&h, &a, &e).await, (json!("15.35"), json!(2)));
    assert_eq!(totals(&h, &a, &other).await, (json!("100.00"), json!(1)));

    let (s, r) = patch(&h, &a, "line", &l1, json!({ "amount": "1.00" })).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(totals(&h, &a, &e).await, (json!("6.25"), json!(2)));
    // a line with no amount counts but adds nothing
    let l3 = id(&post_ok(&h, &a, "line", json!({ "entry": e })).await);
    assert_eq!(totals(&h, &a, &e).await, (json!("6.25"), json!(3)));

    let (s, r) = delete(&h, &a, "line", &l2).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(totals(&h, &a, &e).await, (json!("1.00"), json!(2)));
    let (s, r) = restore(&h, &a, "line", &l2).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(totals(&h, &a, &e).await, (json!("6.25"), json!(3)));
    let (s, _) = delete(&h, &a, "line", &l3).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = delete(&h, &a, "line", &l1).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(totals(&h, &a, &e).await, (json!("5.25"), json!(1)));
    let (s, _) = delete(&h, &a, "line", &l2).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(totals(&h, &a, &e).await, (json!("0.00"), json!(0)));
    // the other entry never moved
    assert_eq!(totals(&h, &a, &other).await, (json!("100.00"), json!(1)));

    // callers cannot write a roll-up
    let (s, r) = patch(&h, &a, "entry", &e, json!({ "total": "99.00" })).await;
    assert!(s.is_client_error(), "{s} {r}");
    assert_eq!(totals(&h, &a, &e).await.0, json!("0.00"));
}

#[tokio::test]
async fn a_posted_entry_locks_its_lines() {
    let Some(h) = harness!() else { return };
    let a = h.actor("lock").await;
    let e = id(&post_ok(&h, &a, "entry", json!({})).await);
    let l = id(&post_ok(&h, &a, "line", json!({ "entry": e, "amount": "3.00" })).await);
    let (s, r) = patch(&h, &a, "entry", &e, json!({ "status": "posted" })).await;
    assert_eq!(s, StatusCode::OK, "{r}");

    let locked = |s: StatusCode, err: &Value| {
        assert_eq!(s, StatusCode::CONFLICT, "{err}");
        assert_eq!(err["code"], "parent.locked", "{err}");
        assert!(err.to_string().contains("The entry is posted"), "{err}");
    };
    let (s, err) = post(&h, &a, "line", json!({ "entry": e, "amount": "1.00" })).await;
    locked(s, &err);
    let (s, err) = patch(&h, &a, "line", &l, json!({ "amount": "9.00" })).await;
    locked(s, &err);
    let (s, err) = delete(&h, &a, "line", &l).await;
    locked(s, &err);
    assert_eq!(totals(&h, &a, &e).await, (json!("3.00"), json!(1)));

    // back to draft: the lines are writable again
    let (s, r) = patch(&h, &a, "entry", &e, json!({ "status": "draft" })).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let (s, r) = patch(&h, &a, "line", &l, json!({ "amount": "9.00" })).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(totals(&h, &a, &e).await, (json!("9.00"), json!(1)));
}

#[tokio::test]
async fn the_parent_reference_cannot_change() {
    let Some(h) = harness!() else { return };
    let a = h.actor("immut").await;
    let e1 = id(&post_ok(&h, &a, "entry", json!({})).await);
    let e2 = id(&post_ok(&h, &a, "entry", json!({})).await);
    let l = id(&post_ok(&h, &a, "line", json!({ "entry": e1, "amount": "2.00" })).await);
    let (s, err) = patch(&h, &a, "line", &l, json!({ "entry": e2 })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(
        first_error(&err),
        ("validation.immutable", "/fields/entry"),
        "{err}"
    );
    assert_eq!(get(&h, &a, "line", &l).await["entry"], json!(e1));
    assert_eq!(totals(&h, &a, &e1).await, (json!("2.00"), json!(1)));
    // a line needs a parent at all
    let (s, err) = post(&h, &a, "line", json!({ "amount": "2.00" })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
}

#[tokio::test]
async fn inherited_fields_are_filled_checked_and_follow_the_parent() {
    let Some(h) = harness!() else { return };
    let a = h.actor("inherit").await;
    let e = id(&post_ok(
        &h,
        &a,
        "entry",
        json!({ "date": "2026-01-05", "rate": "1.5" }),
    )
    .await);
    // left out: filled from the parent
    let l = post_ok(&h, &a, "line", json!({ "entry": e, "amount": "1.00" })).await;
    assert_eq!(l["date"], "2026-01-05", "{l}");
    assert_eq!(l["rate"], "1.5000", "{l}");
    let l = id(&l);
    // the same value written another way is accepted (decimal compare, not text)
    let same = post_ok(
        &h,
        &a,
        "line",
        json!({ "entry": e, "rate": "1.50", "date": "2026-01-05" }),
    )
    .await;
    assert_eq!(same["rate"], "1.5000", "{same}");
    // a different value is rejected
    let (s, err) = post(&h, &a, "line", json!({ "entry": e, "date": "2026-01-06" })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(
        first_error(&err),
        ("validation.inherited", "/fields/date"),
        "{err}"
    );
    let (s, err) = post(&h, &a, "line", json!({ "entry": e, "rate": "1.5001" })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(
        first_error(&err),
        ("validation.inherited", "/fields/rate"),
        "{err}"
    );
    let (s, err) = patch(&h, &a, "line", &l, json!({ "date": "2026-03-01" })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(
        first_error(&err),
        ("validation.inherited", "/fields/date"),
        "{err}"
    );
    let (s, r) = patch(
        &h,
        &a,
        "line",
        &l,
        json!({ "date": "2026-01-05", "memo": "ok" }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");

    // a change on the parent reaches every live child
    let (s, r) = patch(
        &h,
        &a,
        "entry",
        &e,
        json!({ "date": "2026-02-01", "rate": "2" }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    for child in [&l, &id(&same)] {
        let c = get(&h, &a, "line", child).await;
        assert_eq!(c["date"], "2026-02-01", "{c}");
        assert_eq!(c["rate"], "2.0000", "{c}");
    }
    // a null on the parent is inherited as null and rejects a value
    let (s, r) = patch(&h, &a, "entry", &e, json!({ "date": null })).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(get(&h, &a, "line", &l).await["date"], Value::Null);
    let (s, err) = post(&h, &a, "line", json!({ "entry": e, "date": "2026-02-01" })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(
        first_error(&err),
        ("validation.inherited", "/fields/date"),
        "{err}"
    );
}

#[tokio::test]
async fn ref_where_rejects_a_record_outside_the_condition() {
    let Some(h) = harness!() else { return };
    let a = h.actor("refwhere").await;
    let open = id(&post_ok(&h, &a, "account", json!({ "name": "Cash" })).await);
    let closed = id(&post_ok(&h, &a, "account", json!({ "name": "Old", "active": false })).await);
    let e = id(&post_ok(&h, &a, "entry", json!({})).await);
    post_ok(&h, &a, "line", json!({ "entry": e, "account": open })).await;
    let (s, err) = post(&h, &a, "line", json!({ "entry": e, "account": closed })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(
        first_error(&err),
        ("validation.ref_rejected", "/fields/account"),
        "{err}"
    );
    assert_eq!(
        err["errors"][0]["message"], "The account is closed",
        "{err}"
    );
    // a line cannot be moved onto the closed account either
    let l = id(&post_ok(&h, &a, "line", json!({ "entry": e })).await);
    let (s, err) = patch(&h, &a, "line", &l, json!({ "account": closed })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(first_error(&err).0, "validation.ref_rejected", "{err}");
    assert_eq!(totals(&h, &a, &e).await.1, json!(2));
}

/// The `_sync/changes` entries of one record (pull from the start of the tenant's log).
async fn logged(h: &Harness, a: &Actor, model: &str, id: &str) -> Vec<Value> {
    let (s, v) = h
        .get(a, &Harness::url(a, "_sync/changes?since=0&limit=200"))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["changes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["model"] == model && c["id"] == id)
        .cloned()
        .collect()
}

#[tokio::test]
async fn rollup_and_inherited_changes_reach_the_sync_log() {
    // ARC-6: a sync client must pull the parent's new total and the children's new inherited
    // value, not only the row it wrote itself.
    let Some(h) = harness!() else { return };
    let a = h.actor("link-sync").await;
    let e = id(&post_ok(&h, &a, "entry", json!({ "memo": "S1", "rate": "1.5000" })).await);
    let l = id(&post_ok(&h, &a, "line", json!({ "entry": e, "amount": "7.00" })).await);

    let ch = logged(&h, &a, "entry", &e).await;
    let ops: Vec<&str> = ch.iter().map(|c| c["op"].as_str().unwrap()).collect();
    assert_eq!(ops, vec!["create", "update"], "{ch:?}");
    let fields = ch[1]["fields"].as_array().unwrap();
    assert!(fields.contains(&json!("total")), "{fields:?}");
    assert_eq!(ch[1]["record"]["total"], json!("7.00"), "{ch:?}");

    let (s, v) = patch(&h, &a, "entry", &e, json!({ "rate": "2.0000" })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let ch = logged(&h, &a, "line", &l).await;
    let last = ch.last().unwrap();
    assert_eq!(last["op"], "update", "{ch:?}");
    assert_eq!(last["fields"], json!(["rate"]), "{ch:?}");
}

async fn patch_at(h: &Harness, a: &Actor, id: &str, version: &str, body: Value) -> StatusCode {
    let (s, _, _) = h
        .send(
            Method::PATCH,
            &path(a, &format!("entry/{id}")),
            Some(&a.token),
            &[("if-match", &format!("\"{version}\""))],
            Some(body),
        )
        .await;
    s
}

/// TES-5: concurrent writes under one parent keep the roll-up exact, and two updates sent at the
/// same version let exactly one through.
#[tokio::test]
async fn concurrent_lines_sum_exactly_and_one_of_two_same_version_updates_wins() {
    let Some(h) = harness!() else { return };
    let a = h.actor("concur").await;
    let e = id(&post_ok(&h, &a, "entry", json!({ "memo": "C1" })).await);
    let amounts = [
        "1.01", "2.02", "3.03", "4.04", "5.05", "6.06", "7.07", "8.08",
    ];
    let created = futures_util::future::join_all(
        amounts
            .iter()
            .map(|amt| post(&h, &a, "line", json!({ "entry": e, "amount": amt }))),
    )
    .await;
    for (s, v) in &created {
        assert_eq!(*s, StatusCode::CREATED, "concurrent line: {v}");
    }
    assert_eq!(totals(&h, &a, &e).await, (json!("36.36"), json!(8)));

    let v = get(&h, &a, "entry", &e).await["version"].to_string();
    let (s1, s2) = tokio::join!(
        patch_at(&h, &a, &e, &v, json!({ "memo": "first" })),
        patch_at(&h, &a, &e, &v, json!({ "memo": "second" })),
    );
    let mut got = [s1, s2];
    got.sort();
    assert_eq!(got[0], StatusCode::OK, "{got:?}");
    assert!(
        matches!(
            got[1],
            StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED
        ),
        "{got:?}"
    );
}
