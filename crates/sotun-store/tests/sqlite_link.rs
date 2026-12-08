//! Parent links, roll-ups and `ref_where` on the SQLite store (the `ledger` fixture app). The
//! scenarios mirror `link.rs` in the server tests (Postgres), at the store level, plus the
//! migration backfill and tenant isolation.
mod common;

use serde_json::{Value, json};
use sotun_model::AppDef;
use sotun_store::{Access, ModelRef, Record, RecordStore, SqliteStore};
use sotun_types::{Door, Error, Principal};
use uuid::Uuid;

fn ledger() -> AppDef {
    let dir = common::fixtures().join("ledger");
    let app = sotun_model::load_app(&dir).expect("load ledger fixture");
    sotun_model::validate_app(&app, "ledger").expect("ledger fixture is valid");
    app
}

fn rec(v: Value) -> Record {
    v.as_object().expect("object").clone()
}

fn who(tenant: Uuid) -> Principal {
    Principal {
        user_id: Some(Uuid::now_v7()),
        tenant_id: Some(tenant),
        roles: vec!["owner".into()],
        operator: false,
        ..Default::default()
    }
}

fn acc() -> Access {
    Access::new(Door::Internal)
}

fn m(model: &str) -> ModelRef {
    ModelRef::new("ledger", model)
}

async fn mem() -> SqliteStore {
    SqliteStore::open("sqlite::memory:", vec![ledger()])
        .await
        .expect("open memory db")
}

fn id_of(r: &Record) -> Uuid {
    r["id"].as_str().expect("id").parse().unwrap()
}

async fn create(st: &SqliteStore, p: &Principal, model: &str, v: Value) -> Result<Record, Error> {
    st.create(p, &m(model), &rec(v), &acc()).await
}

async fn new(st: &SqliteStore, p: &Principal, model: &str, v: Value) -> Uuid {
    id_of(&create(st, p, model, v).await.unwrap())
}

async fn get(st: &SqliteStore, p: &Principal, model: &str, id: Uuid) -> Record {
    st.get(p, &m(model), id, &acc()).await.unwrap()
}

/// Update at the record's current version (roll-ups bump the parent's version).
async fn patch(
    st: &SqliteStore,
    p: &Principal,
    model: &str,
    id: Uuid,
    v: Value,
) -> Result<Record, Error> {
    let version = get(st, p, model, id).await["version"].as_i64().unwrap();
    st.update(p, &m(model), id, version, &rec(v), &acc()).await
}

async fn delete(st: &SqliteStore, p: &Principal, model: &str, id: Uuid) -> Result<Record, Error> {
    let version = get(st, p, model, id).await["version"].as_i64().unwrap();
    st.delete(p, &m(model), id, version, &acc()).await
}

async fn restore(st: &SqliteStore, p: &Principal, model: &str, id: Uuid) -> Result<Record, Error> {
    st.restore(p, &m(model), id, &acc()).await
}

async fn totals(st: &SqliteStore, p: &Principal, entry: Uuid) -> (Value, Value) {
    let e = get(st, p, "entry", entry).await;
    (e["total"].clone(), e["line_count"].clone())
}

fn first(e: &Error) -> (u16, &str, &str) {
    let fe = e.errors.first();
    (
        e.status,
        fe.map_or("", |f| f.code.as_str()),
        fe.map_or("", |f| f.path.as_str()),
    )
}

#[tokio::test]
async fn roll_ups_follow_create_update_delete_and_restore() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let e = new(&st, &p, "entry", json!({ "memo": "E1" })).await;
    let other = new(&st, &p, "entry", json!({ "memo": "E2" })).await;
    let l1 = new(&st, &p, "line", json!({ "entry": e, "amount": "10.10" })).await;
    let l2 = new(&st, &p, "line", json!({ "entry": e, "amount": "5.25" })).await;
    new(
        &st,
        &p,
        "line",
        json!({ "entry": other, "amount": "100.00" }),
    )
    .await;
    assert_eq!(totals(&st, &p, e).await, (json!("15.35"), json!(2)));
    assert_eq!(totals(&st, &p, other).await, (json!("100.00"), json!(1)));

    // each roll-up refresh is a write of the parent: version and stamp move
    let before = get(&st, &p, "entry", e).await;
    patch(&st, &p, "line", l1, json!({ "amount": "1.00" }))
        .await
        .unwrap();
    let after = get(&st, &p, "entry", e).await;
    assert_eq!(totals(&st, &p, e).await, (json!("6.25"), json!(2)));
    assert_eq!(
        after["version"].as_i64().unwrap(),
        before["version"].as_i64().unwrap() + 1
    );
    assert_eq!(after["updated_by"], json!(p.user_id.unwrap().to_string()));

    // a line with no amount counts but adds nothing
    let l3 = new(&st, &p, "line", json!({ "entry": e })).await;
    assert_eq!(totals(&st, &p, e).await, (json!("6.25"), json!(3)));
    // a write that changes no total leaves the parent alone
    let v = get(&st, &p, "entry", e).await["version"].clone();
    patch(&st, &p, "line", l3, json!({ "memo": "note" }))
        .await
        .unwrap();
    assert_eq!(get(&st, &p, "entry", e).await["version"], v);

    delete(&st, &p, "line", l2).await.unwrap();
    assert_eq!(totals(&st, &p, e).await, (json!("1.00"), json!(2)));
    restore(&st, &p, "line", l2).await.unwrap();
    assert_eq!(totals(&st, &p, e).await, (json!("6.25"), json!(3)));
    delete(&st, &p, "line", l3).await.unwrap();
    delete(&st, &p, "line", l1).await.unwrap();
    assert_eq!(totals(&st, &p, e).await, (json!("5.25"), json!(1)));
    delete(&st, &p, "line", l2).await.unwrap();
    assert_eq!(totals(&st, &p, e).await, (json!("0.00"), json!(0)));
    // the other entry never moved
    assert_eq!(totals(&st, &p, other).await, (json!("100.00"), json!(1)));

    // callers cannot write a roll-up
    let err = patch(&st, &p, "entry", e, json!({ "total": "99.00" }))
        .await
        .unwrap_err();
    assert!((400..500).contains(&err.status), "{err:?}");
    assert_eq!(totals(&st, &p, e).await.0, json!("0.00"));
}

#[tokio::test]
async fn roll_up_sums_are_exact_decimals() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let e = new(&st, &p, "entry", json!({})).await;
    // 0.10 + 0.20 is 0.30000000000000004 through a float; and a total past 2^53 cents
    for amount in ["0.10", "0.20", "90071992547409.93", "-0.01"] {
        new(&st, &p, "line", json!({ "entry": e, "amount": amount })).await;
    }
    assert_eq!(
        totals(&st, &p, e).await,
        (json!("90071992547410.22"), json!(4))
    );
}

#[tokio::test]
async fn a_posted_entry_locks_its_lines() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let e = new(&st, &p, "entry", json!({})).await;
    let l = new(&st, &p, "line", json!({ "entry": e, "amount": "3.00" })).await;
    patch(&st, &p, "entry", e, json!({ "status": "posted" }))
        .await
        .unwrap();

    let locked = |err: Error| {
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "parent.locked"),
            "{err:?}"
        );
        assert_eq!(
            err.detail.as_deref(),
            Some("The entry is posted"),
            "{err:?}"
        );
        assert_eq!(first(&err).2, "/fields/entry", "{err:?}");
    };
    locked(
        create(&st, &p, "line", json!({ "entry": e, "amount": "1.00" }))
            .await
            .unwrap_err(),
    );
    locked(
        patch(&st, &p, "line", l, json!({ "amount": "9.00" }))
            .await
            .unwrap_err(),
    );
    locked(delete(&st, &p, "line", l).await.unwrap_err());
    assert_eq!(totals(&st, &p, e).await, (json!("3.00"), json!(1)));

    // back to draft: the lines are writable again; an archived line cannot come back while posted
    patch(&st, &p, "entry", e, json!({ "status": "draft" }))
        .await
        .unwrap();
    delete(&st, &p, "line", l).await.unwrap();
    patch(&st, &p, "entry", e, json!({ "status": "posted" }))
        .await
        .unwrap();
    locked(restore(&st, &p, "line", l).await.unwrap_err());
    patch(&st, &p, "entry", e, json!({ "status": "draft" }))
        .await
        .unwrap();
    restore(&st, &p, "line", l).await.unwrap();
    patch(&st, &p, "line", l, json!({ "amount": "9.00" }))
        .await
        .unwrap();
    assert_eq!(totals(&st, &p, e).await, (json!("9.00"), json!(1)));

    // an archived parent takes no new lines
    delete(&st, &p, "entry", e).await.unwrap();
    let err = create(&st, &p, "line", json!({ "entry": e }))
        .await
        .unwrap_err();
    assert_eq!(
        first(&err),
        (422, "validation.ref_archived", "/fields/entry"),
        "{err:?}"
    );
}

#[tokio::test]
async fn the_parent_reference_cannot_change() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let e1 = new(&st, &p, "entry", json!({})).await;
    let e2 = new(&st, &p, "entry", json!({})).await;
    let l = new(&st, &p, "line", json!({ "entry": e1, "amount": "2.00" })).await;
    let err = patch(&st, &p, "line", l, json!({ "entry": e2 }))
        .await
        .unwrap_err();
    assert_eq!(
        first(&err),
        (422, "validation.immutable", "/fields/entry"),
        "{err:?}"
    );
    assert_eq!(
        get(&st, &p, "line", l).await["entry"],
        json!(e1.to_string())
    );
    assert_eq!(totals(&st, &p, e1).await, (json!("2.00"), json!(1)));
    // a line needs a parent at all, and one that exists
    let err = create(&st, &p, "line", json!({ "amount": "2.00" }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 422, "{err:?}");
    let err = create(&st, &p, "line", json!({ "entry": Uuid::now_v7() }))
        .await
        .unwrap_err();
    assert_eq!(
        first(&err),
        (422, "validation.ref_missing", "/fields/entry"),
        "{err:?}"
    );
}

#[tokio::test]
async fn inherited_fields_are_filled_checked_and_follow_the_parent() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let e = new(
        &st,
        &p,
        "entry",
        json!({ "date": "2026-01-05", "rate": "1.5" }),
    )
    .await;
    // left out: filled from the parent
    let l = create(&st, &p, "line", json!({ "entry": e, "amount": "1.00" }))
        .await
        .unwrap();
    assert_eq!(l["date"], "2026-01-05", "{l:?}");
    assert_eq!(l["rate"], "1.5000", "{l:?}");
    let l = id_of(&l);
    // the same value written another way is accepted (decimal compare, not text)
    let same = create(
        &st,
        &p,
        "line",
        json!({ "entry": e, "rate": "1.50", "date": "2026-01-05" }),
    )
    .await
    .unwrap();
    assert_eq!(same["rate"], "1.5000", "{same:?}");
    // a different value is rejected
    let err = create(&st, &p, "line", json!({ "entry": e, "date": "2026-01-06" }))
        .await
        .unwrap_err();
    assert_eq!(
        first(&err),
        (422, "validation.inherited", "/fields/date"),
        "{err:?}"
    );
    let err = create(&st, &p, "line", json!({ "entry": e, "rate": "1.5001" }))
        .await
        .unwrap_err();
    assert_eq!(
        first(&err),
        (422, "validation.inherited", "/fields/rate"),
        "{err:?}"
    );
    let err = patch(&st, &p, "line", l, json!({ "date": "2026-03-01" }))
        .await
        .unwrap_err();
    assert_eq!(
        first(&err),
        (422, "validation.inherited", "/fields/date"),
        "{err:?}"
    );
    patch(
        &st,
        &p,
        "line",
        l,
        json!({ "date": "2026-01-05", "memo": "ok" }),
    )
    .await
    .unwrap();

    // a change on the parent reaches every child
    patch(
        &st,
        &p,
        "entry",
        e,
        json!({ "date": "2026-02-01", "rate": "2" }),
    )
    .await
    .unwrap();
    for child in [l, id_of(&same)] {
        let c = get(&st, &p, "line", child).await;
        assert_eq!(c["date"], "2026-02-01", "{c:?}");
        assert_eq!(c["rate"], "2.0000", "{c:?}");
    }
    // a null on the parent is inherited as null and rejects a value
    patch(&st, &p, "entry", e, json!({ "date": null }))
        .await
        .unwrap();
    assert_eq!(get(&st, &p, "line", l).await["date"], Value::Null);
    let err = create(&st, &p, "line", json!({ "entry": e, "date": "2026-02-01" }))
        .await
        .unwrap_err();
    assert_eq!(
        first(&err),
        (422, "validation.inherited", "/fields/date"),
        "{err:?}"
    );
}

#[tokio::test]
async fn ref_where_rejects_a_record_outside_the_condition() {
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let open = new(&st, &p, "account", json!({ "name": "Cash" })).await;
    let closed = new(
        &st,
        &p,
        "account",
        json!({ "name": "Old", "active": false }),
    )
    .await;
    let e = new(&st, &p, "entry", json!({})).await;
    new(&st, &p, "line", json!({ "entry": e, "account": open })).await;
    let err = create(&st, &p, "line", json!({ "entry": e, "account": closed }))
        .await
        .unwrap_err();
    assert_eq!(
        first(&err),
        (422, "validation.ref_rejected", "/fields/account"),
        "{err:?}"
    );
    assert_eq!(err.errors[0].message, "The account is closed");
    // a line cannot be moved onto the closed account either
    let l = new(&st, &p, "line", json!({ "entry": e })).await;
    let err = patch(&st, &p, "line", l, json!({ "account": closed }))
        .await
        .unwrap_err();
    assert_eq!(first(&err).1, "validation.ref_rejected", "{err:?}");
    // an archived account is rejected as well
    delete(&st, &p, "account", open).await.unwrap();
    let err = create(&st, &p, "line", json!({ "entry": e, "account": open }))
        .await
        .unwrap_err();
    assert_eq!(first(&err).1, "validation.ref_rejected", "{err:?}");
    assert_eq!(totals(&st, &p, e).await.1, json!(2));
}

#[tokio::test]
async fn a_missing_ref_where_target_gets_the_same_code_and_text() {
    // SEC-9b: missing, archived and outside-the-condition targets are indistinguishable
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let closed = new(
        &st,
        &p,
        "account",
        json!({ "name": "Old", "active": false }),
    )
    .await;
    let e = new(&st, &p, "entry", json!({})).await;
    let outside = create(&st, &p, "line", json!({ "entry": e, "account": closed }))
        .await
        .unwrap_err();
    let missing = create(
        &st,
        &p,
        "line",
        json!({ "entry": e, "account": Uuid::now_v7() }),
    )
    .await
    .unwrap_err();
    assert_eq!(first(&missing), first(&outside), "{missing:?}");
    assert_eq!(missing.errors[0].message, outside.errors[0].message);
}

#[tokio::test]
async fn writing_a_child_outside_the_scope_is_not_found_and_leaves_the_parent_alone() {
    // SEC-9c: the scoped existence check runs before any link logic
    let st = mem().await;
    let p = who(Uuid::now_v7());
    let mine = new(&st, &p, "account", json!({ "name": "Mine" })).await;
    let theirs = new(&st, &p, "account", json!({ "name": "Theirs" })).await;
    let e = new(&st, &p, "entry", json!({})).await;
    let other = new(&st, &p, "entry", json!({})).await;
    new(
        &st,
        &p,
        "line",
        json!({ "entry": e, "account": mine, "amount": "1.00" }),
    )
    .await;
    let hidden = new(
        &st,
        &p,
        "line",
        json!({ "entry": e, "account": theirs, "amount": "2.00" }),
    )
    .await;
    let scoped = Access {
        scope: Some(sotun_model::Filter::from_value(&json!({ "account": mine })).unwrap()),
        ..acc()
    };
    let before = totals(&st, &p, other).await;
    let version = get(&st, &p, "line", hidden).await["version"]
        .as_i64()
        .unwrap();
    let err = st
        .update(
            &p,
            &m("line"),
            hidden,
            version,
            &rec(json!({ "entry": other })),
            &scoped,
        )
        .await
        .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (404, "record.not_found"),
        "{err:?}"
    );
    assert_eq!(totals(&st, &p, e).await, (json!("3.00"), json!(2)));
    assert_eq!(totals(&st, &p, other).await, before);
    delete(&st, &p, "line", hidden).await.unwrap();
    let err = st
        .restore(&p, &m("line"), hidden, &scoped)
        .await
        .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (404, "record.not_found"),
        "{err:?}"
    );
    assert_eq!(totals(&st, &p, e).await, (json!("1.00"), json!(1)));
}

#[tokio::test]
async fn tenants_never_see_each_others_parents_or_totals() {
    let st = mem().await;
    let (a, b) = (who(Uuid::now_v7()), who(Uuid::now_v7()));
    let ea = new(&st, &a, "entry", json!({})).await;
    new(&st, &a, "line", json!({ "entry": ea, "amount": "4.00" })).await;
    // tenant b cannot hang a line under a's entry
    let err = create(&st, &b, "line", json!({ "entry": ea, "amount": "1.00" }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 422, "{err:?}");
    let eb = new(&st, &b, "entry", json!({})).await;
    new(&st, &b, "line", json!({ "entry": eb, "amount": "1.00" })).await;
    assert_eq!(totals(&st, &a, ea).await, (json!("4.00"), json!(1)));
    assert_eq!(totals(&st, &b, eb).await, (json!("1.00"), json!(1)));
}

fn temp_db(name: &str) -> (std::path::PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("sotun-sqlite-{name}-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let url = format!("sqlite://{}", dir.join("app.db").display());
    (dir, url)
}

#[tokio::test]
async fn a_definition_only_change_is_backfilled_on_the_next_migration() {
    let (dir, url) = temp_db("link-backfill");
    let p = who(Uuid::now_v7());
    // v1: no count roll-up and `rate` not inherited
    let mut v1 = ledger();
    v1.models
        .get_mut("entry")
        .unwrap()
        .fields
        .get_mut("line_count")
        .unwrap()
        .rollup = None;
    v1.models
        .get_mut("line")
        .unwrap()
        .parent
        .as_mut()
        .unwrap()
        .inherit
        .shift_remove("rate");
    let (e, l);
    {
        let st = SqliteStore::open(&url, vec![v1]).await.unwrap();
        e = new(&st, &p, "entry", json!({ "rate": "1.25" })).await;
        l = new(&st, &p, "line", json!({ "entry": e, "amount": "2.50" })).await;
        new(&st, &p, "line", json!({ "entry": e, "amount": "0.50" })).await;
        assert_eq!(totals(&st, &p, e).await, (json!("3.00"), Value::Null));
        assert_eq!(get(&st, &p, "line", l).await["rate"], Value::Null);
        st.close().await;
    }
    // v2 (the fixture): same columns, so no DDL, but the data is brought in line
    let st = SqliteStore::open(&url, vec![ledger()]).await.unwrap();
    assert_eq!(st.migrate(false).await.unwrap(), 0, "no DDL step");
    assert_eq!(totals(&st, &p, e).await, (json!("3.00"), json!(2)));
    assert_eq!(get(&st, &p, "line", l).await["rate"], "1.2500");
    // and a second run writes nothing
    let v = get(&st, &p, "entry", e).await["version"].clone();
    st.migrate(false).await.unwrap();
    assert_eq!(get(&st, &p, "entry", e).await["version"], v);
    st.close().await;
    std::fs::remove_dir_all(&dir).ok();
}
