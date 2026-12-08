//! Workflows, computed fields and reports against a real Postgres.
mod common;

use axum::http::StatusCode;
use common::{Actor, Harness, uniq};
use serde_json::{Value, json};

async fn order(
    h: &Harness,
    a: &Actor,
    customer: &str,
    subtotal: Option<&str>,
    tax: Option<&str>,
) -> Value {
    let mut f = json!({ "number": format!("O-{}", uniq()), "customer": customer });
    if let Some(s) = subtotal {
        f["subtotal"] = json!(s);
    }
    if let Some(t) = tax {
        f["tax_rate"] = json!(t);
    }
    h.create_ok(a, "order", f).await
}

fn tr(id: &Value, version: i64) -> Value {
    json!({ "id": id, "version": version })
}

#[tokio::test]
async fn stored_and_virtual_computed_fields_are_filled_by_the_engine() {
    let Some(h) = harness!() else { return };
    let a = h.actor("cmp").await;
    let c = h.customer(&a, "Fay").await;
    let o = order(
        &h,
        &a,
        c["id"].as_str().unwrap(),
        Some("100.00"),
        Some("20"),
    )
    .await;
    // 100.00 * 1.20, scale 2, as an exact decimal string
    assert_eq!(o["total"], "120.00", "{o}");
    assert_eq!(o["status"], "draft");
    assert!(o["label"].as_str().unwrap().ends_with("/ draft"), "{o}");
    // empty inputs coalesce to zero
    let o2 = order(&h, &a, c["id"].as_str().unwrap(), None, None).await;
    assert_eq!(o2["total"], "0.00", "{o2}");
    // the stored value follows the inputs on update
    let (s, upd) = h
        .patch(
            &a,
            "order",
            o["id"].as_str().unwrap(),
            1,
            json!({ "subtotal": "10.10" }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{upd}");
    assert_eq!(upd["total"], "12.12", "{upd}");
    // computed fields cannot be written by callers
    let (s, err) = h
        .patch(
            &a,
            "order",
            o["id"].as_str().unwrap(),
            2,
            json!({ "total": "1.00" }),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
}

#[tokio::test]
async fn money_survives_the_round_trip_without_float_drift() {
    let Some(h) = harness!() else { return };
    let a = h.actor("mny").await;
    let c = h.customer(&a, "Gus").await;
    let o = order(&h, &a, c["id"].as_str().unwrap(), Some("0.10"), None).await;
    let id = o["id"].as_str().unwrap();
    let (_, o2) = h
        .patch(&a, "order", id, 1, json!({ "subtotal": "0.30" }))
        .await;
    assert_eq!(o2["subtotal"], "0.30");
    // a JSON number is taken as its decimal text, never as a binary float (0.1 stays 0.10)
    let (s, o3) = h
        .patch(&a, "order", id, 2, json!({ "subtotal": 0.1 }))
        .await;
    assert_eq!(s, StatusCode::OK, "{o3}");
    assert_eq!(o3["subtotal"], "0.10", "{o3}");
    // more decimals than the scale is an error, not silent rounding
    let (s, err) = h
        .patch(&a, "order", id, 3, json!({ "subtotal": "0.123" }))
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(err["errors"][0]["code"], "validation.scale", "{err}");
    // the check constraint is enforced by the database as well as the validator
    let (s, err) = h
        .patch(&a, "order", id, 3, json!({ "subtotal": "-1.00" }))
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
}

#[tokio::test]
async fn the_workflow_moves_a_record_through_its_states() {
    let Some(h) = harness!() else { return };
    let a = h.actor("wf").await;
    let c = h.customer(&a, "Hal").await;
    let o = order(&h, &a, c["id"].as_str().unwrap(), Some("50.00"), None).await;
    let id = o["id"].clone();

    let (s, placed) = h.call(&a, "shop.order.place", tr(&id, 1)).await;
    assert_eq!(s, StatusCode::OK, "{placed}");
    assert_eq!(placed["status"], "placed");
    assert!(
        placed["placed_on"].is_string(),
        "the transition sets placed_on: {placed}"
    );
    assert!(
        placed["due_on"].is_string(),
        "the stored due_on follows placed_on: {placed}"
    );
    let v = placed["version"].as_i64().unwrap();
    assert!(v > 1);

    let (s, paid) = h.call(&a, "shop.order.pay", tr(&id, v)).await;
    assert_eq!(s, StatusCode::OK, "{paid}");
    assert_eq!(paid["status"], "paid");
}

#[tokio::test]
async fn workflow_failures_come_in_a_stable_order_with_stable_codes() {
    let Some(h) = harness!() else { return };
    let a = h.actor("wff").await;
    let c = h.customer(&a, "Ida").await;
    let cid = c["id"].as_str().unwrap();

    // guard: the order has no subtotal
    let empty = order(&h, &a, cid, None, None).await;
    let (s, err) = h.call(&a, "shop.order.place", tr(&empty["id"], 1)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["code"], "workflow.guard_failed");
    assert!(err.to_string().contains("needs a subtotal"), "{err}");

    // wrong source state: draft cannot be paid
    let (s, err) = h.call(&a, "shop.order.pay", tr(&empty["id"], 1)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["code"], "workflow.invalid_transition");

    // a stale version is a 412 before anything else is evaluated
    let (s, err) = h.call(&a, "shop.order.cancel", tr(&empty["id"], 7)).await;
    assert_eq!(s, StatusCode::PRECONDITION_FAILED, "{err}");

    // fields a transition does not accept are refused
    let (s, err) = h
        .call(
            &a,
            "shop.order.cancel",
            json!({ "id": empty["id"], "version": 1, "fields": { "note": "x" } }),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(
        err["errors"][0]["code"], "workflow.field_not_accepted",
        "{err}"
    );

    // final state: cancelled is the end
    let (s, cancelled) = h.call(&a, "shop.order.cancel", tr(&empty["id"], 1)).await;
    assert_eq!(s, StatusCode::OK, "{cancelled}");
    let v = cancelled["version"].as_i64().unwrap();
    let (s, err) = h.call(&a, "shop.order.cancel", tr(&empty["id"], v)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["code"], "workflow.final_state");

    // the status field itself is read-only for plain updates
    let o = order(&h, &a, cid, Some("1.00"), None).await;
    let (s, err) = h
        .patch(
            &a,
            "order",
            o["id"].as_str().unwrap(),
            1,
            json!({ "status": "paid" }),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
}

#[tokio::test]
async fn the_report_aggregates_exactly_and_adds_totals() {
    let Some(h) = harness!() else { return };
    let a = h.actor("rep").await;
    let c = h.customer(&a, "Jo").await;
    let cid = c["id"].as_str().unwrap();
    order(&h, &a, cid, Some("10.10"), None).await; // draft
    order(&h, &a, cid, Some("20.20"), None).await; // draft
    let p = order(&h, &a, cid, Some("5.05"), None).await;
    let (s, _) = h.call(&a, "shop.order.place", tr(&p["id"], 1)).await;
    assert_eq!(s, StatusCode::OK);

    let (s, rep) = h.call(&a, "shop.report.sales_by_status", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{rep}");
    let rows = rep["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 2, "{rep}");
    let draft = rows
        .iter()
        .find(|r| r["status"] == "draft")
        .expect("draft row");
    assert_eq!(draft["orders"], 2);
    assert_eq!(draft["value"], "30.30", "decimal sums, no float: {rep}");
    assert_eq!(draft["biggest"], "20.20");
    let placed = rows
        .iter()
        .find(|r| r["status"] == "placed")
        .expect("placed row");
    assert_eq!(placed["orders"], 1);
    assert_eq!(placed["value"], "5.05");
    let totals = &rep["totals"];
    assert_eq!(totals["orders"], 3, "{rep}");
    assert_eq!(totals["value"], "35.35", "{rep}");

    // a filter narrows it, an unknown field is refused
    let (s, rep) = h
        .call(
            &a,
            "shop.report.sales_by_status",
            json!({ "filter": { "status": "placed" } }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{rep}");
    assert_eq!(rep["rows"].as_array().unwrap().len(), 1);
    let (s, err) = h
        .call(
            &a,
            "shop.report.sales_by_status",
            json!({ "filter": { "nope": 1 } }),
        )
        .await;
    assert!(s.is_client_error(), "{s} {err}");
}

#[tokio::test]
async fn migrating_a_tenant_twice_changes_nothing() {
    let Some(h) = harness!() else { return };
    let a = h.actor("mig").await;
    let (apps, _) = sotun_server::load_apps(&h.cfg.apps_dir).expect("apps");
    let store =
        sotun_store::PgStore::new(h.pool.clone(), Some(h.cfg.owner_database_url.clone()), apps);
    let first = store
        .migrate_tenant(a.tenant_id, false)
        .await
        .expect("first migrate");
    assert!(!first.steps.is_empty(), "a fresh tenant needs tables");
    assert!(!first.has_destructive());
    let second = store
        .migrate_tenant(a.tenant_id, false)
        .await
        .expect("second migrate");
    assert!(
        second.is_empty(),
        "second run must be a no-op: {}",
        second.render()
    );
    assert_eq!(first.fingerprint, second.fingerprint);
    let dry = store.plan_tenant(a.tenant_id).await.expect("plan");
    assert!(dry.is_empty(), "{}", dry.render());
    // data written through the API afterwards is unharmed by another migrate
    let c = h.customer(&a, "Kim").await;
    store
        .migrate_tenant(a.tenant_id, false)
        .await
        .expect("third migrate");
    let (_, still) = h
        .get(
            &a,
            &Harness::url(&a, &format!("shop/customer/{}", c["id"].as_str().unwrap())),
        )
        .await;
    assert_eq!(still["name"], "Kim");
    assert!(store.tenant_schemas().await.unwrap().contains(&a.tenant_id));
}
