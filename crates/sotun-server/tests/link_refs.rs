//! SEC-9b / SEC-14: ref checks leak nothing about rows the caller cannot see, and a `sotun.user`
//! ref (which has no foreign key) only accepts members of the current workspace.
mod common;
use axum::http::{Method, StatusCode};
use common::{Actor, Harness};
use serde_json::{Value, json};
use sotun_server::{AppState, build_kernel, router};
use uuid::Uuid;

const APP: &str = "app: refs
version: 0.1.0
title: { en: Refs }
models:
  account:
    title: { en: Account }
    display: name
    fields:
      name:   { type: string, required: true, max: 100 }
      active: { type: bool, default: true }
  task:
    title: { en: Task }
    display: title
    fields:
      title:   { type: string, max: 100 }
      owner:   { type: ref, to: sotun.user }
      account: { type: ref, to: account, ref_where: { active: { eq: true } } }
      watchers: { type: many2many, to: sotun.user }
";

/// The shared harness, with the `refs` app loaded instead of the fixture apps.
async fn refs_harness() -> Option<Harness> {
    let base = harness!()?;
    let dir = std::env::temp_dir().join(format!("sotun-link-refs-{}", common::uniq()));
    std::fs::create_dir_all(dir.join("refs")).expect("apps dir");
    std::fs::write(dir.join("refs").join("app.yaml"), APP).expect("app.yaml");
    let mut cfg = base.cfg.clone();
    cfg.apps_dir = dir;
    let kernel = build_kernel(&cfg, &base.pool).expect("kernel");
    let mcp = sotun_mcp::McpServer::new(kernel.clone());
    let state = AppState {
        pool: base.pool.clone(),
        cfg: cfg.clone(),
        kernel,
        mcp,
    };
    let app = router(state.clone());
    Some(Harness {
        state,
        app,
        pool: base.pool.clone(),
        owner: base.owner.clone(),
        cfg,
    })
}

fn path(a: &Actor, rest: &str) -> String {
    Harness::url(a, &format!("refs/{rest}"))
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

async fn patch(h: &Harness, a: &Actor, model: &str, id: &str, body: Value) -> (StatusCode, Value) {
    let (_, cur) = h.get(a, &path(a, &format!("{model}/{id}"))).await;
    let v = cur["version"].to_string();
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

/// The whole `errors` list of a 422, so two refusals can be compared word for word.
fn rejected(s: StatusCode, v: &Value, field: &str) -> Value {
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    let e = &v["errors"];
    assert_eq!(e.as_array().map(Vec::len), Some(1), "{v}");
    assert_eq!(e[0]["code"], "validation.ref_rejected", "{v}");
    assert_eq!(e[0]["path"], format!("/fields/{field}"), "{v}");
    e.clone()
}

#[tokio::test]
async fn a_rejected_ref_looks_the_same_whatever_the_reason() {
    let Some(h) = refs_harness().await else {
        return;
    };
    let a = h.actor("reforacle").await;
    let b = h.actor("reforacle-b").await;
    let open = post_ok(&h, &a, "account", json!({ "name": "Cash" })).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let closed = post_ok(&h, &a, "account", json!({ "name": "Old", "active": false })).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    // a live account in someone else's workspace: invisible here, like a random id
    let foreign = post_ok(&h, &b, "account", json!({ "name": "Theirs" })).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    post_ok(&h, &a, "task", json!({ "title": "ok", "account": open })).await;

    let mut seen = vec![];
    for target in [closed, foreign, Uuid::new_v4().to_string()] {
        let (s, v) = post(&h, &a, "task", json!({ "title": "x", "account": target })).await;
        seen.push(rejected(s, &v, "account"));
    }
    assert_eq!(
        seen[0], seen[1],
        "archived/closed vs another workspace's row"
    );
    assert_eq!(seen[0], seen[2], "closed vs a row that does not exist");
}

#[tokio::test]
async fn a_user_ref_must_be_a_member_of_this_workspace() {
    let Some(h) = refs_harness().await else {
        return;
    };
    let a = h.actor("userref").await;
    let b = h.actor("userref-b").await;
    let mate = h.member(&a, "userref-mate", &["member"]).await;

    // the owner and an invited member are fine, and so is no owner at all
    let t = post_ok(
        &h,
        &a,
        "task",
        json!({ "title": "mine", "owner": a.user_id }),
    )
    .await;
    post_ok(
        &h,
        &a,
        "task",
        json!({ "title": "mate", "owner": mate.user_id }),
    )
    .await;
    post_ok(&h, &a, "task", json!({ "title": "nobody" })).await;

    // a user of another workspace and a user that does not exist get the same refusal
    let other = json!({ "title": "x", "owner": b.user_id });
    let (s, v) = post(&h, &a, "task", other).await;
    let cross = rejected(s, &v, "owner");
    let ghost = json!({ "title": "x", "owner": Uuid::new_v4() });
    let (s, v) = post(&h, &a, "task", ghost).await;
    assert_eq!(cross, rejected(s, &v, "owner"), "same answer for both");

    // an update cannot move the owner out of the workspace either
    let id = t["id"].as_str().unwrap();
    let (s, v) = patch(&h, &a, "task", id, json!({ "owner": b.user_id })).await;
    rejected(s, &v, "owner");
    let (s, v) = patch(&h, &a, "task", id, json!({ "owner": mate.user_id })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn a_many2many_user_list_only_accepts_members_of_this_workspace() {
    let Some(h) = refs_harness().await else {
        return;
    };
    let a = h.actor("m2muser").await;
    let b = h.actor("m2muser-b").await;
    let mate = h.member(&a, "m2muser-mate", &["member"]).await;

    // members are fine, an empty list too
    let t = post_ok(
        &h,
        &a,
        "task",
        json!({ "title": "ok", "watchers": [a.user_id, mate.user_id] }),
    )
    .await;
    post_ok(&h, &a, "task", json!({ "title": "none", "watchers": [] })).await;

    // one foreign user hidden among members: refused, and the same as a user that does not exist
    let mixed = json!({ "title": "x", "watchers": [a.user_id, b.user_id] });
    let (s, v) = post(&h, &a, "task", mixed).await;
    let cross = rejected(s, &v, "watchers");
    let ghost = json!({ "title": "x", "watchers": [Uuid::new_v4()] });
    let (s, v) = post(&h, &a, "task", ghost).await;
    assert_eq!(cross, rejected(s, &v, "watchers"), "same answer for both");

    // an update cannot add one either, and a refused update leaves the list as it was
    let id = t["id"].as_str().unwrap();
    let (s, v) = patch(&h, &a, "task", id, json!({ "watchers": [b.user_id] })).await;
    rejected(s, &v, "watchers");
    let (s, v) = patch(&h, &a, "task", id, json!({ "watchers": [mate.user_id] })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}
