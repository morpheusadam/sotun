//! `GET /events`: every subscriber only sees what its own policy lets it read (SEC-3), and a user
//! can hold only a few streams at once.
mod common;

use std::pin::Pin;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{Method, Request, StatusCode};
use common::{Actor, Harness};
use futures_util::{Stream, StreamExt};
use serde_json::json;
use sotun_kernel::{Ctx, Event};
use sotun_types::{Door, Principal};
use tower::ServiceExt;

type Chunks = Pin<Box<dyn Stream<Item = Result<Bytes, axum::Error>> + Send>>;

/// One open `/events` stream.
struct Sse {
    chunks: Chunks,
    text: String,
}

impl Sse {
    /// The `event:` kinds received so far plus whatever arrives within `wait`.
    async fn kinds(&mut self, wait: Duration) -> Vec<String> {
        let end = tokio::time::Instant::now() + wait;
        while let Ok(Some(Ok(b))) = tokio::time::timeout_at(end, self.chunks.next()).await {
            self.text.push_str(&String::from_utf8_lossy(&b));
        }
        self.text
            .lines()
            .filter_map(|l| l.strip_prefix("event:"))
            .map(|k| k.trim().to_string())
            .collect()
    }
}

impl Sse {
    /// The `payload` of every event received so far.
    fn payloads(&self) -> Vec<serde_json::Value> {
        self.text
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .filter_map(|d| serde_json::from_str::<serde_json::Value>(d.trim()).ok())
            .map(|e| e["payload"].clone())
            .collect()
    }
}

const WAIT: Duration = Duration::from_millis(900);

async fn open(h: &Harness, a: &Actor) -> (StatusCode, Option<Sse>) {
    let req = Request::builder()
        .method(Method::GET)
        .uri(Harness::url(a, "events"))
        .header("authorization", format!("Bearer {}", a.token))
        .body(Body::empty())
        .unwrap();
    let resp = h.app.clone().oneshot(req).await.expect("infallible");
    let status = resp.status();
    if status != StatusCode::OK {
        return (status, None);
    }
    let chunks: Chunks = Box::pin(resp.into_body().into_data_stream());
    (
        status,
        Some(Sse {
            chunks,
            text: String::new(),
        }),
    )
}

async fn open_ok(h: &Harness, a: &Actor) -> Sse {
    let (s, sse) = open(h, a).await;
    assert_eq!(s, StatusCode::OK);
    sse.expect("stream")
}

fn emit(h: &Harness, a: &Actor, kind: &str, payload: serde_json::Value) {
    let p = Principal {
        tenant_id: Some(a.tenant_id),
        ..Default::default()
    };
    let ctx = Ctx::new(&h.state.kernel, p, Door::Http);
    h.state
        .kernel
        .emit(&ctx, Event::new(kind, Some(a.tenant_id), payload));
}

#[tokio::test]
async fn a_member_without_get_permission_gets_no_record_events() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("rta").await;
    let intern = h.member(&owner, "rti", &["shop.intern"]).await;
    let mut admin = open_ok(&h, &owner).await;
    let mut blind = open_ok(&h, &intern).await;
    h.customer(&owner, "Hidden").await;
    let seen = admin.kinds(WAIT).await;
    assert!(
        seen.iter().any(|k| k == "shop.customer.created.v1"),
        "{seen:?}"
    );
    assert!(blind.kinds(WAIT).await.is_empty());
}

#[tokio::test]
async fn a_member_with_get_permission_receives_record_events() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("rtb").await;
    let m = h.member(&owner, "rtc", &["member"]).await;
    let mut s = open_ok(&h, &m).await;
    h.customer(&owner, "Visible").await;
    let seen = s.kinds(WAIT).await;
    assert!(
        seen.iter().any(|k| k == "shop.customer.created.v1"),
        "{seen:?}"
    );
}

#[tokio::test]
async fn a_row_scoped_member_only_sees_events_of_records_in_scope() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("rtd").await;
    let mine = h.member(&owner, "rte", &["shop.mine"]).await;
    let mut s = open_ok(&h, &mine).await;
    // a record of the owner: outside the member's `when: { owner: true }` scope
    h.customer(&owner, "NotMine").await;
    assert!(
        s.kinds(WAIT).await.is_empty(),
        "an event of a record the member cannot read leaked"
    );
    // a record the member created: inside the scope
    h.create_ok(&mine, "customer", json!({ "name": "Mine" }))
        .await;
    let seen = s.kinds(WAIT).await;
    assert_eq!(
        seen,
        vec!["shop.customer.created.v1".to_string()],
        "{seen:?}"
    );
}

#[tokio::test]
async fn events_of_other_kinds_reach_tenant_admins_only() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("rtf").await;
    let m = h.member(&owner, "rtg", &["member"]).await;
    let mut admin = open_ok(&h, &owner).await;
    let mut member = open_ok(&h, &m).await;
    emit(&h, &owner, "crm.import.finished.v1", json!({ "rows": 3 }));
    emit(&h, &owner, "sotun.test.ping.v1", json!({}));
    // a forged record payload on a kind that is not that record's own kind
    let c = h.customer(&owner, "Forge").await;
    emit(
        &h,
        &owner,
        "billing.invoice.sent.v1",
        json!({ "app": "shop", "model": "customer", "id": c["id"], "version": 1 }),
    );
    let a = admin.kinds(WAIT).await;
    for k in [
        "crm.import.finished.v1",
        "sotun.test.ping.v1",
        "billing.invoice.sent.v1",
    ] {
        assert!(a.iter().any(|x| x == k), "admin misses {k}: {a:?}");
    }
    let got = member.kinds(WAIT).await;
    assert_eq!(
        got,
        vec!["shop.customer.created.v1".to_string()],
        "a member sees only the record event: {got:?}"
    );
}

#[tokio::test]
async fn events_of_another_workspace_never_arrive() {
    let Some(h) = harness!() else { return };
    let a = h.actor("rth").await;
    let b = h.actor("rti2").await;
    let mut sa = open_ok(&h, &a).await;
    h.customer(&b, "Other").await;
    assert!(sa.kinds(WAIT).await.is_empty());
}

#[tokio::test]
async fn a_user_holds_at_most_five_streams_and_the_slot_returns_when_one_closes() {
    let Some(h) = harness!() else { return };
    let a = h.actor("rtj").await;
    let mut open_streams = vec![];
    for _ in 0..5 {
        open_streams.push(open_ok(&h, &a).await);
    }
    let (s, _) = open(&h, &a).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    // another user is not affected by this one's streams
    let other = h.actor("rtk").await;
    let (s, _) = open(&h, &other).await;
    assert_eq!(s, StatusCode::OK);
    // closing one stream frees a slot
    drop(open_streams.pop());
    let (s, _) = open(&h, &a).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn a_transition_event_hides_the_state_values_from_a_member_who_cannot_read_them() {
    let Some(h) = harness!() else { return };
    let owner = h.actor("rtl").await;
    let blind = h.member(&owner, "rtm", &["shop.blind"]).await;
    let plain = h.member(&owner, "rtn", &["member"]).await;
    let mut hidden = open_ok(&h, &blind).await;
    let mut shown = open_ok(&h, &plain).await;
    let c = h.customer(&owner, "Flow").await;
    let o = h
        .create_ok(
            &owner,
            "order",
            json!({ "number": format!("O-{}", common::uniq()), "customer": c["id"], "subtotal": "10.00" }),
        )
        .await;
    let (s, placed) = h
        .call(
            &owner,
            "shop.order.place",
            json!({ "id": o["id"], "version": o["version"] }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{placed}");
    let kinds = shown.kinds(WAIT).await;
    assert!(
        kinds.iter().any(|k| k == "shop.order.transitioned.v1"),
        "{kinds:?}"
    );
    assert!(
        shown
            .payloads()
            .iter()
            .any(|p| p["from"] == "draft" && p["to"] == "placed"),
        "a member who reads `status` gets the transition values: {}",
        shown.text
    );
    let kinds = hidden.kinds(WAIT).await;
    assert!(
        kinds.iter().any(|k| k == "shop.order.transitioned.v1"),
        "the member still learns that the order changed: {kinds:?}"
    );
    let seen = hidden.payloads();
    assert!(!seen.is_empty());
    for p in seen {
        for key in ["from", "to", "transition"] {
            assert!(
                p.get(key).is_none(),
                "`{key}` leaked to a member who cannot read `status`: {p}"
            );
        }
    }
}
