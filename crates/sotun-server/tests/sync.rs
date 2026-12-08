//! Local-first sync against a real Postgres: the change log, pull cursors, idempotent push,
//! last-writer-wins per field by HLC, conflict records, scoping and the `_sync` REST routes.
mod common;
use axum::http::{Method, StatusCode};
use common::{Actor, Harness, uniq};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// The text form of an HLC (`{wall:012x}-{counter:04x}-{node}`).
fn hlc(wall: u64, counter: u16) -> String {
    format!("{wall:012x}-{counter:04x}-dev1")
}

fn op(op_id: &str, model: &str, id: &str, kind: &str, clock: &str, fields: Value) -> Value {
    json!({ "op_id": op_id, "app": "shop", "model": model, "id": id, "op": kind, "hlc": clock, "fields": fields })
}

async fn push(h: &Harness, a: &Actor, ops: Vec<Value>) -> (StatusCode, Value) {
    let (s, _, v) = h
        .send(
            Method::POST,
            &Harness::url(a, "_sync/push"),
            Some(&a.token),
            &[],
            Some(json!({ "ops": ops })),
        )
        .await;
    (s, v)
}

/// Push one operation and return its result.
async fn push1(h: &Harness, a: &Actor, o: Value) -> Value {
    let (s, v) = push(h, a, vec![o]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["results"][0].clone()
}

async fn pull(h: &Harness, a: &Actor, since: i64, limit: i64) -> Value {
    let (s, v) = h
        .get(
            a,
            &Harness::url(a, &format!("_sync/changes?since={since}&limit={limit}")),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

fn changes_of(page: &Value) -> Vec<Value> {
    page["changes"].as_array().unwrap().clone()
}

async fn record(h: &Harness, a: &Actor, model: &str, id: &str) -> Value {
    let (s, v) = h
        .call(
            a,
            &format!("shop.{model}.list"),
            json!({ "filter": { "id": { "in": [id] } }, "include_archived": true, "limit": 10 }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["items"][0].clone()
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn email(tag: &str) -> String {
    format!("{tag}-{}@example.com", uniq())
}

#[tokio::test]
async fn a_pushed_create_is_applied_logged_and_pulled() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-create").await;
    let id = new_id();
    let t = now_ms() - 10_000;
    let r = push1(
        &h,
        &a,
        op(
            "c1",
            "customer",
            &id,
            "create",
            &hlc(t, 0),
            json!({ "name": "Ada", "email": email("ada") }),
        ),
    )
    .await;
    assert_eq!(r["status"], "applied", "{r}");
    assert_eq!(r["duplicate"], false);
    assert!(r["seq"].as_i64().unwrap() >= 1);
    let applied: Vec<&str> = r["applied"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert!(applied.contains(&"name") && applied.contains(&"email"));
    // the client chose the record id
    assert_eq!(record(&h, &a, "customer", &id).await["name"], "Ada");

    let page = pull(&h, &a, 0, 100).await;
    let ch = changes_of(&page);
    assert_eq!(ch.len(), 1, "{page}");
    assert_eq!(ch[0]["op"], "create");
    assert_eq!(ch[0]["id"], json!(id));
    assert_eq!(ch[0]["model"], "customer");
    assert_eq!(ch[0]["record"]["name"], "Ada");
    // the per-field clock of the winning write is the pushed one
    assert_eq!(ch[0]["clocks"]["name"], json!(hlc(t, 0)));
    assert_eq!(page["has_more"], false);
    assert_eq!(page["cursor"], page["head"]);
    assert_eq!(page["cursor"], ch[0]["seq"]);
    assert!(page["hlc"].as_str().unwrap().ends_with("-srv"));
}

#[tokio::test]
async fn pushing_the_same_op_id_again_changes_nothing() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-idem").await;
    let id = new_id();
    let t = now_ms() - 10_000;
    let create = op(
        "same-1",
        "customer",
        &id,
        "create",
        &hlc(t, 0),
        json!({ "name": "Once", "email": email("once") }),
    );
    let first = push1(&h, &a, create.clone()).await;
    assert_eq!(first["status"], "applied");
    assert_eq!(first["duplicate"], false);
    let again = push1(&h, &a, create).await;
    assert_eq!(again["duplicate"], true);
    assert_eq!(again["status"], "applied");
    assert_eq!(again["seq"], first["seq"]);
    assert_eq!(again["applied"], first["applied"]);
    let rec = record(&h, &a, "customer", &id).await;
    assert_eq!(rec["version"], 1, "a repeated push must not write again");
    assert_eq!(changes_of(&pull(&h, &a, 0, 100).await).len(), 1);

    // an update repeated with the same op id: also a single write, and the same answer
    let upd = op(
        "same-2",
        "customer",
        &id,
        "update",
        &hlc(t + 5, 0),
        json!({ "name": "Twice" }),
    );
    let u1 = push1(&h, &a, upd.clone()).await;
    let u2 = push1(&h, &a, upd).await;
    assert_eq!(u1["status"], "applied");
    assert_eq!(u2["duplicate"], true);
    assert_eq!(u2["seq"], u1["seq"]);
    assert_eq!(record(&h, &a, "customer", &id).await["version"], 2);
    assert_eq!(changes_of(&pull(&h, &a, 0, 100).await).len(), 2);
}

#[tokio::test]
async fn a_duplicate_inside_one_batch_and_across_batches_is_the_same_op() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-batch").await;
    let id = new_id();
    let t = now_ms() - 10_000;
    let o = op(
        "b-1",
        "customer",
        &id,
        "create",
        &hlc(t, 0),
        json!({ "name": "Batch", "email": email("batch") }),
    );
    let (s, v) = push(&h, &a, vec![o.clone(), o.clone()]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["results"][0]["duplicate"], false);
    assert_eq!(v["results"][1]["duplicate"], true);
    assert_eq!(v["results"][0]["seq"], v["results"][1]["seq"]);
    assert_eq!(changes_of(&pull(&h, &a, 0, 100).await).len(), 1);
    assert!(v["head"].as_i64().unwrap() >= 1);
}

#[tokio::test]
async fn updates_are_last_writer_wins_per_field_and_the_loser_is_recorded() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-lww").await;
    let id = new_id();
    let t = now_ms() - 60_000;
    push1(
        &h,
        &a,
        op(
            "l-c",
            "customer",
            &id,
            "create",
            &hlc(t, 0),
            json!({ "name": "Base", "email": email("lww") }),
        ),
    )
    .await;
    // newer write wins
    let r = push1(
        &h,
        &a,
        op(
            "l-1",
            "customer",
            &id,
            "update",
            &hlc(t + 20, 0),
            json!({ "name": "A" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "applied", "{r}");
    // an older write to the same field loses, a field nobody wrote yet is applied
    let r = push1(
        &h,
        &a,
        op(
            "l-2",
            "customer",
            &id,
            "update",
            &hlc(t + 10, 0),
            json!({ "name": "B", "vip": true }),
        ),
    )
    .await;
    assert_eq!(r["status"], "applied", "{r}");
    assert_eq!(r["applied"], json!(["vip"]));
    let c = &r["conflicts"][0];
    assert_eq!(c["field"], "name");
    assert_eq!(c["reason"], "lww_lost");
    assert_eq!(c["winner_hlc"], json!(hlc(t + 20, 0)));
    assert_eq!(c["loser_hlc"], json!(hlc(t + 10, 0)));
    assert_eq!(
        c["value"], "B",
        "the losing value is kept so nothing vanishes silently"
    );
    assert!(!c["message"]["fa"].as_str().unwrap().is_ascii());
    assert!(c["message"]["en"].as_str().unwrap().contains("name"));
    let rec = record(&h, &a, "customer", &id).await;
    assert_eq!(rec["name"], "A");
    assert_eq!(rec["vip"], true);

    // an operation that loses every field is superseded and writes nothing
    let r = push1(
        &h,
        &a,
        op(
            "l-3",
            "customer",
            &id,
            "update",
            &hlc(t + 5, 0),
            json!({ "name": "C" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "superseded", "{r}");
    assert_eq!(r["seq"], Value::Null);
    assert_eq!(r["applied"], json!([]));
    assert_eq!(r["conflicts"][0]["reason"], "lww_lost");
    assert_eq!(record(&h, &a, "customer", &id).await["name"], "A");

    // a tie on the full HLC loses too (the stored write is not replaced)
    let r = push1(
        &h,
        &a,
        op(
            "l-4",
            "customer",
            &id,
            "update",
            &hlc(t + 20, 0),
            json!({ "name": "D" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "superseded", "{r}");

    // the counter orders writes inside one millisecond
    let r = push1(
        &h,
        &a,
        op(
            "l-5",
            "customer",
            &id,
            "update",
            &hlc(t + 20, 1),
            json!({ "name": "E" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "applied", "{r}");
    assert_eq!(record(&h, &a, "customer", &id).await["name"], "E");

    // the conflicts are listed, newest last, with their op ids
    let (s, list) = h
        .get(&a, &Harness::url(&a, "_sync/conflicts?limit=50"))
        .await;
    assert_eq!(s, StatusCode::OK, "{list}");
    let ids: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["op_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["l-2", "l-3", "l-4"], "{list}");
    assert_eq!(list["has_more"], false);
    assert_eq!(list["items"][0]["record_id"], json!(id));
    assert_eq!(list["items"][0]["conflict"]["reason"], "lww_lost");
}

#[tokio::test]
async fn an_older_client_write_loses_to_a_newer_rest_write() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-rest").await;
    let c = h.customer(&a, "Rest").await;
    let id = c["id"].as_str().unwrap().to_string();
    // the REST write is stamped with the server clock (now); this client edit is a minute old
    let (s, upd) = h
        .patch(&a, "customer", &id, 1, json!({ "name": "Server" }))
        .await;
    assert_eq!(s, StatusCode::OK, "{upd}");
    let r = push1(
        &h,
        &a,
        op(
            "r-1",
            "customer",
            &id,
            "update",
            &hlc(now_ms() - 60_000, 0),
            json!({ "name": "Offline" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "superseded", "{r}");
    assert!(
        r["conflicts"][0]["winner_hlc"]
            .as_str()
            .unwrap()
            .ends_with("-srv")
    );
    assert_eq!(record(&h, &a, "customer", &id).await["name"], "Server");
    // a client write made after that (slightly in the future is fine) wins
    let r = push1(
        &h,
        &a,
        op(
            "r-2",
            "customer",
            &id,
            "update",
            &hlc(now_ms() + 5_000, 0),
            json!({ "name": "Later" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "applied", "{r}");
    assert_eq!(record(&h, &a, "customer", &id).await["name"], "Later");
}

#[tokio::test]
async fn rest_writes_land_in_the_log_in_order() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-log").await;
    let c = h.customer(&a, "Logged").await;
    let id = c["id"].as_str().unwrap().to_string();
    let (s, _) = h
        .patch(&a, "customer", &id, 1, json!({ "name": "Logged 2" }))
        .await;
    assert_eq!(s, StatusCode::OK);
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
    let (s, _, _) = h
        .send(
            Method::POST,
            &Harness::url(&a, &format!("shop/customer/{id}/restore")),
            Some(&a.token),
            &[],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let page = pull(&h, &a, 0, 100).await;
    let ch = changes_of(&page);
    let ops: Vec<&str> = ch.iter().map(|c| c["op"].as_str().unwrap()).collect();
    assert_eq!(ops, vec!["create", "update", "delete", "restore"], "{page}");
    // seq is gapless and increasing, hlc never goes back
    let seqs: Vec<i64> = ch.iter().map(|c| c["seq"].as_i64().unwrap()).collect();
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "{seqs:?}");
    let clocks: Vec<&str> = ch.iter().map(|c| c["hlc"].as_str().unwrap()).collect();
    assert!(clocks.windows(2).all(|w| w[0] < w[1]), "{clocks:?}");
    assert_eq!(ch[1]["fields"], json!(["name"]));
    // the current state of the record is attached (restored: readable again)
    assert_eq!(ch[3]["record"]["name"], "Logged 2");
}

#[tokio::test]
async fn delete_and_restore_are_ordered_by_their_clocks() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-del").await;
    let id = new_id();
    let t = now_ms() - 60_000;
    push1(
        &h,
        &a,
        op(
            "d-c",
            "customer",
            &id,
            "create",
            &hlc(t, 0),
            json!({ "name": "Gone", "email": email("gone") }),
        ),
    )
    .await;
    let r = push1(
        &h,
        &a,
        op(
            "d-1",
            "customer",
            &id,
            "delete",
            &hlc(t + 100, 0),
            json!({}),
        ),
    )
    .await;
    assert_eq!(r["status"], "applied", "{r}");
    // an edit of an archived record is not applied and says why
    let r = push1(
        &h,
        &a,
        op(
            "d-2",
            "customer",
            &id,
            "update",
            &hlc(t + 150, 0),
            json!({ "name": "Edit" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "superseded", "{r}");
    assert_eq!(r["conflicts"][0]["reason"], "record_archived");
    // deleting what is already deleted is quietly done, without a conflict
    let r = push1(
        &h,
        &a,
        op(
            "d-3",
            "customer",
            &id,
            "delete",
            &hlc(t + 160, 0),
            json!({}),
        ),
    )
    .await;
    assert_eq!(r["status"], "superseded", "{r}");
    assert_eq!(r["conflicts"], json!([]));
    // a restore older than the delete loses
    let r = push1(
        &h,
        &a,
        op(
            "d-4",
            "customer",
            &id,
            "restore",
            &hlc(t + 50, 0),
            json!({}),
        ),
    )
    .await;
    assert_eq!(r["status"], "superseded", "{r}");
    assert_eq!(r["conflicts"][0]["field"], "_archived");
    assert_eq!(r["conflicts"][0]["reason"], "lww_lost");
    assert!(record(&h, &a, "customer", &id).await["archived_at"].is_string());
    // a newer restore wins, and then the edit can be sent again
    let r = push1(
        &h,
        &a,
        op(
            "d-5",
            "customer",
            &id,
            "restore",
            &hlc(t + 200, 0),
            json!({}),
        ),
    )
    .await;
    assert_eq!(r["status"], "applied", "{r}");
    assert!(record(&h, &a, "customer", &id).await["archived_at"].is_null());
    let r = push1(
        &h,
        &a,
        op(
            "d-6",
            "customer",
            &id,
            "update",
            &hlc(t + 300, 0),
            json!({ "name": "Back" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "applied", "{r}");
    // a delete older than the restore loses
    let r = push1(
        &h,
        &a,
        op(
            "d-7",
            "customer",
            &id,
            "delete",
            &hlc(t + 120, 0),
            json!({}),
        ),
    )
    .await;
    assert_eq!(r["status"], "superseded", "{r}");
    assert_eq!(r["conflicts"][0]["reason"], "lww_lost");
    assert_eq!(record(&h, &a, "customer", &id).await["name"], "Back");
}

#[tokio::test]
async fn a_create_of_an_existing_id_acts_as_an_update() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-upsert").await;
    let id = new_id();
    let t = now_ms() - 60_000;
    let mail = email("up");
    push1(
        &h,
        &a,
        op(
            "u-1",
            "customer",
            &id,
            "create",
            &hlc(t, 0),
            json!({ "name": "First", "email": mail }),
        ),
    )
    .await;
    // the same record created on a second device with a different op id
    let r = push1(
        &h,
        &a,
        op(
            "u-2",
            "customer",
            &id,
            "create",
            &hlc(t + 10, 0),
            json!({ "name": "Second", "email": mail }),
        ),
    )
    .await;
    assert_eq!(r["status"], "applied", "{r}");
    assert_eq!(record(&h, &a, "customer", &id).await["name"], "Second");
    // and a staler second create loses field by field
    let r = push1(
        &h,
        &a,
        op(
            "u-3",
            "customer",
            &id,
            "create",
            &hlc(t + 5, 0),
            json!({ "name": "Stale", "email": mail }),
        ),
    )
    .await;
    assert_eq!(r["status"], "superseded", "{r}");
    assert_eq!(record(&h, &a, "customer", &id).await["name"], "Second");
}

#[tokio::test]
async fn bad_operations_are_rejected_one_by_one_and_do_not_stop_the_batch() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-bad").await;
    let id = new_id();
    let t = now_ms() - 10_000;
    let good = op(
        "bad-ok",
        "customer",
        &id,
        "create",
        &hlc(t, 0),
        json!({ "name": "Fine", "email": email("fine") }),
    );
    let (s, v) = push(
        &h,
        &a,
        vec![
            op(
                "bad id",
                "customer",
                &id,
                "create",
                &hlc(t, 0),
                json!({ "name": "x" }),
            ),
            op(
                "bad-hlc",
                "customer",
                &id,
                "create",
                "nope",
                json!({ "name": "x" }),
            ),
            op(
                "bad-skew",
                "customer",
                &id,
                "create",
                &hlc(now_ms() + 3 * 86_400_000, 0),
                json!({ "name": "x" }),
            ),
            op("bad-model", "nothing", &id, "create", &hlc(t, 0), json!({})),
            op(
                "bad-field",
                "customer",
                &id,
                "create",
                &hlc(t, 0),
                json!({ "name": "x", "nope": 1 }),
            ),
            op(
                "bad-empty",
                "customer",
                &new_id(),
                "update",
                &hlc(t, 0),
                json!({}),
            ),
            op(
                "bad-missing",
                "customer",
                &new_id(),
                "update",
                &hlc(t, 0),
                json!({ "name": "x" }),
            ),
            good,
        ],
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let r = v["results"].as_array().unwrap();
    let want = [
        "sync.invalid_op_id",
        "sync.invalid_hlc",
        "sync.clock_skew",
        "sync.unknown_model",
        "validation",
        "sync.no_fields",
        "record.not_found",
    ];
    for (i, code) in want.iter().enumerate() {
        assert_eq!(r[i]["status"], "rejected", "#{i}: {}", r[i]);
        assert!(
            r[i]["error"].to_string().contains(code),
            "#{i} expected `{code}` in {}",
            r[i]["error"]
        );
        assert_eq!(r[i]["seq"], Value::Null);
    }
    assert_eq!(r[7]["status"], "applied", "{}", r[7]);
    // a rejected operation is not remembered: it can be fixed and resent under the same id
    let fixed = push1(
        &h,
        &a,
        op(
            "bad-hlc",
            "customer",
            &new_id(),
            "create",
            &hlc(t, 0),
            json!({ "name": "Fixed", "email": email("fx") }),
        ),
    )
    .await;
    assert_eq!(fixed["status"], "applied", "{fixed}");
    assert_eq!(fixed["duplicate"], false);
}

#[tokio::test]
async fn request_level_limits_and_unknown_parameters_are_400s() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-limits").await;
    let t = now_ms() - 10_000;
    let many: Vec<Value> = (0..201)
        .map(|i| {
            op(
                &format!("m-{i}"),
                "customer",
                &new_id(),
                "create",
                &hlc(t, 0),
                json!({ "name": "x" }),
            )
        })
        .collect();
    let (s, v) = push(&h, &a, many).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert!(v.to_string().contains("sync.ops_count"), "{v}");
    let (s, v) = push(&h, &a, vec![]).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert!(v.to_string().contains("sync.ops_count"), "{v}");
    let (s, _, v) = h
        .send(
            Method::POST,
            &Harness::url(&a, "_sync/push"),
            Some(&a.token),
            &[],
            Some(json!({ "nope": 1 })),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v.to_string().contains("sync.invalid_push"), "{v}");
    let (s, v) = h
        .get(&a, &Harness::url(&a, "_sync/changes?since=abc"))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = h.get(&a, &Harness::url(&a, "_sync/changes?cursor=1")).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    // a limit outside 1..=200 is a clear validation error, not a silent clamp
    let (s, v) = h
        .get(&a, &Harness::url(&a, "_sync/changes?limit=100000"))
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    let (s, v) = h
        .get(&a, &Harness::url(&a, "_sync/changes?limit=200"))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn the_sync_routes_need_a_signed_in_member_of_the_tenant() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-auth").await;
    let b = h.actor("sync-auth-b").await;
    let (s, _, _) = h
        .send(
            Method::GET,
            &Harness::url(&a, "_sync/changes"),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // another tenant's token cannot read this tenant's log
    let (s, _) = h
        .get(&a, &format!("/api/v1/t/{}/_sync/changes", b.slug))
        .await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "got {s}"
    );
}

#[tokio::test]
async fn pull_pages_through_the_log_with_a_cursor() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-page").await;
    let mut ids = Vec::new();
    for i in 0..5 {
        let c = h.customer(&a, &format!("P{i}")).await;
        ids.push(c["id"].as_str().unwrap().to_string());
    }
    let mut seen = Vec::new();
    let mut cursor = 0;
    let mut rounds = 0;
    loop {
        let page = pull(&h, &a, cursor, 2).await;
        let ch = changes_of(&page);
        assert!(ch.len() <= 2);
        for c in &ch {
            seen.push(c["id"].as_str().unwrap().to_string());
        }
        let next = page["cursor"].as_i64().unwrap();
        assert!(next >= cursor);
        cursor = next;
        rounds += 1;
        if !page["has_more"].as_bool().unwrap() {
            break;
        }
        assert!(rounds < 10, "the cursor did not advance");
    }
    assert_eq!(rounds, 3);
    assert_eq!(seen, ids);
    // caught up: nothing new, cursor unchanged
    let page = pull(&h, &a, cursor, 10).await;
    assert_eq!(changes_of(&page).len(), 0);
    assert_eq!(page["cursor"], json!(cursor));
    assert_eq!(page["has_more"], false);
    // a new write shows up after the cursor
    let c = h.customer(&a, "Late").await;
    let page = pull(&h, &a, cursor, 10).await;
    let ch = changes_of(&page);
    assert_eq!(ch.len(), 1);
    assert_eq!(ch[0]["id"], c["id"]);
}

#[tokio::test]
async fn the_log_is_per_tenant() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-iso-a").await;
    let b = h.actor("sync-iso-b").await;
    let c = h.customer(&a, "OnlyA").await;
    assert_eq!(changes_of(&pull(&h, &b, 0, 100).await).len(), 0);
    let page = pull(&h, &a, 0, 100).await;
    assert_eq!(changes_of(&page)[0]["id"], c["id"]);
    // both tenants number their log from 1
    h.customer(&b, "OnlyB").await;
    assert_eq!(changes_of(&pull(&h, &b, 0, 100).await)[0]["seq"], 1);
    assert_eq!(changes_of(&page)[0]["seq"], 1);
    // an op id is scoped to its tenant: the same id in another tenant is a new operation
    let t = now_ms() - 10_000;
    let o = |id: &str| {
        op(
            "shared-op",
            "customer",
            id,
            "create",
            &hlc(t, 0),
            json!({ "name": "S", "email": email("s") }),
        )
    };
    let ra = push1(&h, &a, o(&new_id())).await;
    let rb = push1(&h, &b, o(&new_id())).await;
    assert_eq!(ra["duplicate"], false);
    assert_eq!(rb["duplicate"], false);
}

#[tokio::test]
async fn pull_shows_a_member_only_what_they_may_read_and_masks_fields() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("sync-scope").await;
    let member = h.member(&owner, "reader", &["member"]).await;
    let (s, c) = h
        .create(
            &owner,
            "customer",
            json!({ "name": "Masked", "email": email("m"), "secret_note": "hush" }),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{c}");
    // a model the member has no read capability for
    let tag = h
        .create_ok(&owner, "tag", json!({ "name": format!("t-{}", uniq()) }))
        .await;
    let page = pull(&h, &owner, 0, 100).await;
    assert_eq!(changes_of(&page).len(), 2);
    assert_eq!(changes_of(&page)[0]["record"]["secret_note"], "hush");

    let page = pull(&h, &member, 0, 100).await;
    let ch = changes_of(&page);
    assert_eq!(ch.len(), 1, "{page}");
    assert_eq!(ch[0]["id"], c["id"]);
    assert!(
        ch[0]["record"].get("secret_note").is_none(),
        "masked field leaked: {}",
        ch[0]["record"]
    );
    assert_eq!(ch[0]["record"]["name"], "Masked");
    assert!(!ch.iter().any(|c| c["id"] == tag["id"]));
    // the skipped entry was still consumed, so the member's cursor is not stuck behind it
    assert_eq!(page["cursor"], page["head"]);
    assert_eq!(page["has_more"], false);
}

#[tokio::test]
async fn a_member_sees_only_their_own_conflicts_an_owner_sees_all() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("sync-cf").await;
    let member = h.member(&owner, "editor", &["member"]).await;
    let c = h.customer(&owner, "Shared").await;
    let id = c["id"].as_str().unwrap().to_string();
    let old = hlc(now_ms() - 600_000, 0);
    let r = push1(
        &h,
        &member,
        op(
            "cf-m",
            "customer",
            &id,
            "update",
            &old,
            json!({ "name": "M" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "superseded", "{r}");
    let r = push1(
        &h,
        &owner,
        op(
            "cf-o",
            "customer",
            &id,
            "update",
            &old,
            json!({ "name": "O" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "superseded", "{r}");

    let ids = |v: &Value| -> Vec<String> {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["op_id"].as_str().unwrap().to_string())
            .collect()
    };
    let (s, mine) = h
        .get(&member, &Harness::url(&member, "_sync/conflicts"))
        .await;
    assert_eq!(s, StatusCode::OK, "{mine}");
    assert_eq!(ids(&mine), vec!["cf-m"]);
    let (s, all) = h
        .get(&owner, &Harness::url(&owner, "_sync/conflicts"))
        .await;
    assert_eq!(s, StatusCode::OK, "{all}");
    assert_eq!(ids(&all), vec!["cf-m", "cf-o"]);
    // paging by `after`
    let first = all["items"][0]["id"].as_i64().unwrap();
    let (_, rest) = h
        .get(
            &owner,
            &Harness::url(&owner, &format!("_sync/conflicts?after={first}")),
        )
        .await;
    assert_eq!(ids(&rest), vec!["cf-o"]);
    let (_, one) = h
        .get(&owner, &Harness::url(&owner, "_sync/conflicts?limit=1"))
        .await;
    assert_eq!(ids(&one), vec!["cf-m"]);
    assert_eq!(one["has_more"], true);
    assert_eq!(one["next_after"], json!(first));
}

#[tokio::test]
async fn a_push_is_checked_against_the_callers_permissions() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("sync-perm").await;
    let member = h.member(&owner, "limited", &["member"]).await;
    let t = now_ms() - 10_000;
    // members may not write tags at all
    let r = push1(
        &h,
        &member,
        op(
            "p-1",
            "tag",
            &new_id(),
            "create",
            &hlc(t, 0),
            json!({ "name": format!("t-{}", uniq()) }),
        ),
    )
    .await;
    assert_eq!(r["status"], "rejected", "{r}");
    assert!(r["error"].to_string().contains("authz.denied"), "{r}");
    // members may not delete customers
    let c = h.customer(&owner, "Keep").await;
    let id = c["id"].as_str().unwrap().to_string();
    let r = push1(
        &h,
        &member,
        op(
            "p-2",
            "customer",
            &id,
            "delete",
            &hlc(now_ms() + 1_000, 0),
            json!({}),
        ),
    )
    .await;
    assert_eq!(r["status"], "rejected", "{r}");
    assert_eq!(
        record(&h, &owner, "customer", &id).await["archived_at"],
        Value::Null
    );
    // a member may write the fields they are allowed to write
    let r = push1(
        &h,
        &member,
        op(
            "p-3",
            "customer",
            &id,
            "update",
            &hlc(now_ms() + 1_000, 0),
            json!({ "name": "By member" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "applied", "{r}");
}

#[tokio::test]
async fn pull_marks_a_hard_deleted_record_with_a_null_state() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-hard").await;
    // `tag` has archive: false, so deleting it removes the row for good
    let tag = h
        .create_ok(&a, "tag", json!({ "name": format!("t-{}", uniq()) }))
        .await;
    let id = tag["id"].as_str().unwrap().to_string();
    let (s, _, v) = h
        .send(
            Method::DELETE,
            &Harness::url(&a, &format!("shop/tag/{id}")),
            Some(&a.token),
            &[("if-match", "\"1\"")],
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let ch = changes_of(&pull(&h, &a, 0, 100).await);
    // the create of a record that no longer exists is not worth sending; the delete is
    let ops: Vec<&str> = ch.iter().map(|c| c["op"].as_str().unwrap()).collect();
    assert_eq!(ops, vec!["delete"], "{ch:?}");
    assert_eq!(ch[0]["record"], Value::Null);
    assert_eq!(ch[0]["id"], json!(id));
    // a client edit of a record that is gone is refused with the reason
    let r = push1(
        &h,
        &a,
        op(
            "hd-1",
            "tag",
            &id,
            "update",
            &hlc(now_ms() + 1_000, 0),
            json!({ "name": "again" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "superseded", "{r}");
    assert_eq!(r["conflicts"][0]["reason"], "record_deleted");
}

#[tokio::test]
async fn an_op_id_belongs_to_the_user_who_sent_it() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("sync-opscope").await;
    let member = h.member(&owner, "scoped", &["member"]).await;
    let c = h.customer(&owner, "Scoped").await;
    let id = c["id"].as_str().unwrap().to_string();
    let t = now_ms() + 1_000;
    let r = push1(
        &h,
        &member,
        op(
            "same-id",
            "customer",
            &id,
            "update",
            &hlc(t, 0),
            json!({ "name": "From member" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "applied", "{r}");
    // another member's identical op id is a different operation, not a replay of the first
    let r = push1(
        &h,
        &owner,
        op(
            "same-id",
            "customer",
            &id,
            "update",
            &hlc(t + 10, 0),
            json!({ "name": "From owner" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "applied", "{r}");
    assert_eq!(r["duplicate"], false, "{r}");
    assert_eq!(
        record(&h, &owner, "customer", &id).await["name"],
        "From owner"
    );
    // each user's own repeat is still recognised
    let r = push1(
        &h,
        &member,
        op(
            "same-id",
            "customer",
            &id,
            "update",
            &hlc(t, 0),
            json!({ "name": "From member" }),
        ),
    )
    .await;
    assert_eq!(r["duplicate"], true, "{r}");
    assert_eq!(r["status"], "applied", "{r}");
}

#[tokio::test]
async fn a_caller_who_may_not_write_leaves_no_trace_even_when_every_field_would_lose() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("sync-notrace").await;
    let member = h.member(&owner, "reader2", &["member"]).await;
    let tag = h
        .create_ok(&owner, "tag", json!({ "name": format!("t-{}", uniq()) }))
        .await;
    let id = tag["id"].as_str().unwrap().to_string();
    // an old clock: it would lose, and a superseded answer would store a conflict
    for (i, kind) in ["update", "delete"].iter().enumerate() {
        let r = push1(
            &h,
            &member,
            op(
                &format!("nt-{i}"),
                "tag",
                &id,
                kind,
                &hlc(now_ms() - 600_000, 0),
                if *kind == "update" {
                    json!({ "name": "x" })
                } else {
                    json!({})
                },
            ),
        )
        .await;
        assert_eq!(r["status"], "rejected", "{kind}: {r}");
        assert!(r["error"].to_string().contains("authz.denied"), "{r}");
    }
    let (s, mine) = h
        .get(&member, &Harness::url(&member, "_sync/conflicts"))
        .await;
    assert_eq!(s, StatusCode::OK, "{mine}");
    assert_eq!(mine["items"].as_array().unwrap().len(), 0, "{mine}");
}

#[tokio::test]
async fn the_platform_namespace_is_not_a_sync_target() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-reserved").await;
    for model in ["me", "sync", "users"] {
        let r = push1(
            &h,
            &a,
            json!({ "op_id": format!("rs-{model}"), "app": "sotun", "model": model,
                    "id": new_id(), "op": "update", "hlc": hlc(now_ms() - 1_000, 0),
                    "fields": { "name": "x" } }),
        )
        .await;
        assert_eq!(r["status"], "rejected", "{model}: {r}");
        assert!(r["error"].to_string().contains("sync.unknown_model"), "{r}");
    }
}

#[tokio::test]
async fn pull_lists_only_the_field_names_the_caller_may_read() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("sync-fieldnames").await;
    let member = h.member(&owner, "reader3", &["member"]).await;
    let c = h.customer(&owner, "Names").await;
    let id = c["id"].as_str().unwrap().to_string();
    let r = push1(
        &h,
        &owner,
        op(
            "fn-1",
            "customer",
            &id,
            "update",
            &hlc(now_ms() + 1_000, 0),
            json!({ "name": "Names 2", "secret_note": "hush" }),
        ),
    )
    .await;
    assert_eq!(r["status"], "applied", "{r}");
    let upd = |page: &Value| -> Value {
        changes_of(page)
            .into_iter()
            .rev()
            .find(|c| c["op"] == "update")
            .expect("an update change")
    };
    let theirs = upd(&pull(&h, &member, 0, 100).await);
    let fields: Vec<&str> = theirs["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert!(fields.contains(&"name"), "{theirs}");
    assert!(
        !fields.contains(&"secret_note"),
        "masked field name leaked: {theirs}"
    );
    let ours = upd(&pull(&h, &owner, 0, 100).await);
    assert!(ours["fields"].to_string().contains("secret_note"), "{ours}");
}

#[tokio::test]
async fn clock_columns_compare_bytewise_like_the_rust_clock() {
    let Some(h) = harness!() else { return };
    for (table, column) in [
        ("sync_changes", "hlc"),
        ("sync_clocks", "hlc"),
        ("sync_ops", "hlc"),
        ("sync_conflicts", "winner_hlc"),
        ("sync_conflicts", "loser_hlc"),
    ] {
        let c: Option<String> = sqlx::query_scalar(
            "select collation_name::text from information_schema.columns
              where table_schema = 'sotun' and table_name = $1 and column_name = $2",
        )
        .bind(table)
        .bind(column)
        .fetch_one(&h.owner)
        .await
        .unwrap();
        assert_eq!(c.as_deref(), Some("C"), "{table}.{column}");
    }
    // the text form of two clocks that differ only in the node id: upper case sorts first
    let lt: bool = sqlx::query_scalar(
        "select '000000000001-0000-Zed' collate \"C\" < '000000000001-0000-alpha'",
    )
    .fetch_one(&h.owner)
    .await
    .unwrap();
    assert!(lt);
    assert!(hlc(1, 0).replace("dev1", "Zed") < hlc(1, 0).replace("dev1", "alpha"));
}

#[tokio::test]
async fn pull_does_not_tell_a_scoped_member_of_deletes_outside_their_scope() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("sync-scoped-del").await;
    // `shop.mine` may read only the customers it created; `member` reads every customer
    let mine = h.member(&owner, "mine", &["shop.mine"]).await;
    let wide = h.member(&owner, "wide", &["member"]).await;
    let theirs = h
        .create_ok(
            &owner,
            "customer",
            json!({ "name": "Foreign", "email": email("foreign") }),
        )
        .await;
    let foreign = theirs["id"].as_str().unwrap().to_string();
    let r = push1(
        &h,
        &owner,
        op(
            "sd-1",
            "customer",
            &foreign,
            "delete",
            &hlc(now_ms() + 1_000, 0),
            json!({}),
        ),
    )
    .await;
    assert_eq!(r["status"], "applied", "{r}");
    let own = h
        .create_ok(
            &mine,
            "customer",
            json!({ "name": "Own", "email": email("own") }),
        )
        .await;

    let page = pull(&h, &mine, 0, 100).await;
    let ch = changes_of(&page);
    assert!(
        !ch.iter().any(|c| c["id"] == json!(foreign)),
        "a delete outside the caller's scope leaked: {page}"
    );
    assert!(ch.iter().any(|c| c["id"] == own["id"]), "{page}");
    assert_eq!(page["cursor"], page["head"]);

    // a caller without a row scope still hears of the delete
    let ch = changes_of(&pull(&h, &wide, 0, 100).await);
    assert!(
        ch.iter()
            .any(|c| c["id"] == json!(foreign) && c["op"] == "delete"),
        "{ch:?}"
    );
}

/// A model without `sync: true` is neither logged nor open to push.
#[tokio::test]
async fn a_model_that_is_not_synced_stays_out_of_the_log() {
    let Some(h) = harness!() else { return };
    let a = h.actor("sync-off").await;
    let head = pull(&h, &a, 0, 200).await["head"].clone();
    let (s, _, v) = h
        .send(
            Method::POST,
            &Harness::url(&a, "shop/document"),
            Some(&a.token),
            &[],
            Some(json!({ "title": "Local only" })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let page = pull(&h, &a, 0, 200).await;
    assert_eq!(page["head"], head, "{page}");
    assert!(changes_of(&page).iter().all(|c| c["model"] != "document"));

    let o = op(
        "off-1",
        "document",
        &new_id(),
        "create",
        &hlc(now_ms(), 0),
        json!({ "title": "From a device" }),
    );
    let r = push1(&h, &a, o).await;
    assert_eq!(r["status"], "rejected", "{r}");
    assert_eq!(r["error"]["code"], "sync.model_not_synced", "{r}");
}
