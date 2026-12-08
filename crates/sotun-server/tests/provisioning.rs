//! SEC-1 (the server holds no owner credential), SEC-9c (scope check before link logic) and the
//! `serve` guard. The database tests skip without `SOTUN_TEST_DATABASE_URL` (see tests/common).
mod common;
use std::path::PathBuf;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::{Actor, Harness, uniq};
use serde_json::{Value, json};
use sotun_core::{Config, RunEnv};
use sotun_server::{AppState, build_kernel, router, serve_config};
use sotun_store::PgStore;
use sotun_types::Principal;
use uuid::Uuid;

/// The provisioner drains the whole request table, so the tests that file or serve requests
/// must not overlap.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A second harness on the same database whose kernel was built from `cfg`.
fn rebuild(h: &Harness, cfg: Config) -> Harness {
    let kernel = build_kernel(&cfg, &h.pool).expect("kernel");
    let mcp = sotun_mcp::McpServer::new(kernel.clone());
    let state = AppState {
        pool: h.pool.clone(),
        cfg: cfg.clone(),
        kernel,
        mcp,
    };
    Harness {
        app: router(state.clone()),
        state,
        pool: h.pool.clone(),
        owner: h.owner.clone(),
        cfg,
    }
}

/// The server as deployed: runtime role only, no owner URL.
fn without_owner(h: &Harness) -> Harness {
    let mut cfg = h.cfg.clone();
    cfg.owner_database_url = String::new();
    assert!(cfg.owner_url().is_none());
    rebuild(h, cfg)
}

/// What `sotun provisioner` builds: the owner path over the same apps as `h`.
fn provisioner(h: &Harness) -> PgStore {
    let (apps, _) = sotun_server::load_apps(&h.cfg.apps_dir).expect("apps");
    PgStore::new(h.pool.clone(), Some(h.cfg.owner_database_url.clone()), apps)
}

/// A temp apps dir holding only the `ledger` fixture (plus a policies file when given).
fn ledger_dir(policies: Option<&str>) -> PathBuf {
    let dir = std::env::temp_dir()
        .join(format!("sotun-prov-{}", uniq()))
        .join("ledger");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(
        common::fixtures().join("ledger/app.yaml"),
        dir.join("app.yaml"),
    )
    .unwrap();
    if let Some(p) = policies {
        std::fs::write(dir.join("policies.yaml"), p).unwrap();
    }
    dir.parent().unwrap().to_path_buf()
}

async fn requests_for(h: &Harness, tenant: Uuid) -> i64 {
    sqlx::query_scalar("select count(*)::bigint from sotun.provision_requests where tenant_id = $1")
        .bind(tenant)
        .fetch_one(&h.owner)
        .await
        .expect("count requests")
}

fn principal(a: &Actor) -> Principal {
    Principal {
        user_id: Some(a.user_id),
        tenant_id: Some(a.tenant_id),
        roles: vec!["owner".into()],
        operator: false,
        ..Default::default()
    }
}

async fn list_customers(h: &Harness, a: &Actor) -> (StatusCode, axum::http::HeaderMap, Value) {
    h.send(
        Method::GET,
        &Harness::url(a, "shop/customer"),
        Some(&a.token),
        &[],
        None,
    )
    .await
}

// ------------------------------------------------------------------------------------ SEC-1

#[tokio::test]
async fn kernel_without_owner_serves_a_provisioned_tenant() {
    let Some(h) = harness!() else { return };
    let a = h.actor("prov-a").await;
    // the owner path creates the schema (what `sotun migrate` / the provisioner do)
    h.customer(&a, "first").await;
    let n = without_owner(&h);
    let c = n.customer(&a, "second").await;
    let id = c["id"].as_str().expect("id").to_string();
    let (s, v) = n
        .get(&a, &Harness::url(&a, &format!("shop/customer/{id}")))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = n
        .patch(
            &a,
            "customer",
            &id,
            c["version"].as_i64().unwrap(),
            json!({ "name": "renamed" }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, _, v) = list_customers(&n, &a).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["items"].as_array().map(Vec::len), Some(2), "{v}");
    assert_eq!(
        requests_for(&h, a.tenant_id).await,
        0,
        "no request for a current tenant"
    );
}

#[tokio::test]
async fn fresh_tenant_gets_503_then_the_provisioner_makes_it_work() {
    let Some(h) = harness!() else { return };
    let _g = SERIAL.lock().await;
    let a = h.actor("prov-b").await;
    let n = without_owner(&h);
    let (s, hd, v) = list_customers(&n, &a).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(v["code"], "store.provisioning", "{v}");
    assert!(hd.contains_key("retry-after"), "Retry-After is set: {hd:?}");
    assert_eq!(
        requests_for(&h, a.tenant_id).await,
        1,
        "the request is queued"
    );

    let done = provisioner(&h)
        .run_provision_once()
        .await
        .expect("run once");
    assert!(done.contains(&a.tenant_id), "provisioned: {done:?}");
    assert_eq!(
        requests_for(&h, a.tenant_id).await,
        0,
        "the request is cleared"
    );
    let (s, _, v) = list_customers(&n, &a).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn a_running_provisioner_is_waited_for() {
    let Some(h) = harness!() else { return };
    let _g = SERIAL.lock().await;
    let a = h.actor("prov-c").await;
    let n = without_owner(&h);
    let p = provisioner(&h);
    let bg = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(700)).await;
        p.run_provision_once().await.expect("run once");
    });
    let (s, _, v) = list_customers(&n, &a).await;
    bg.await.unwrap();
    assert_eq!(s, StatusCode::OK, "served within the wait: {v}");
    assert_eq!(requests_for(&h, a.tenant_id).await, 0);
}

#[tokio::test]
async fn a_stale_schema_is_refreshed_by_the_provisioner_not_the_server() {
    let Some(h) = harness!() else { return };
    let _g = SERIAL.lock().await;
    // provisioned while only `ledger` was installed
    let mut cfg = h.cfg.clone();
    cfg.apps_dir = ledger_dir(None);
    let old = rebuild(&h, cfg);
    let a = old.actor("prov-d").await;
    let (s, _, v) = old
        .send(
            Method::POST,
            &Harness::url(&a, "ledger/entry"),
            Some(&a.token),
            &[],
            Some(json!({ "memo": "e" })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    // the full catalog (shop + ledger) differs from what the schema holds
    let n = without_owner(&h);
    let (s, _, v) = list_customers(&n, &a).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(requests_for(&h, a.tenant_id).await, 1);
    provisioner(&h)
        .run_provision_once()
        .await
        .expect("run once");
    let (s, _, v) = list_customers(&n, &a).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // and a second pass finds nothing to do
    assert!(
        provisioner(&h)
            .run_provision_once()
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_member_cannot_file_a_request_for_another_workspace() {
    let Some(h) = harness!() else { return };
    let a = h.actor("prov-e").await;
    let b = h.actor("prov-f").await;
    let insert = "insert into sotun.provision_requests (tenant_id) values ($1)";
    // as a member of A: own workspace is fine, B is refused by the policy
    let mut tx = sotun_db::begin(&h.pool, &principal(&a)).await.unwrap();
    let own = sqlx::query(insert)
        .bind(a.tenant_id)
        .execute(tx.conn())
        .await;
    assert!(own.is_ok(), "own workspace: {own:?}");
    tx.commit().await.unwrap();
    let mut tx = sotun_db::begin(&h.pool, &principal(&a)).await.unwrap();
    let other = sqlx::query(insert)
        .bind(b.tenant_id)
        .execute(tx.conn())
        .await;
    let msg = format!("{other:?}");
    assert!(
        other.is_err() && msg.contains("row-level security"),
        "foreign workspace: {msg}"
    );
    drop(tx);
    assert_eq!(requests_for(&h, b.tenant_id).await, 0);
    // the runtime role can neither read nor change the queue
    let mut tx = sotun_db::begin(&h.pool, &principal(&a)).await.unwrap();
    let read = sqlx::query("select tenant_id from sotun.provision_requests")
        .fetch_all(tx.conn())
        .await;
    assert!(read.is_err(), "no SELECT for sotun_app");
    drop(tx);
    // clean up the row filed for A (owner role)
    sqlx::query("delete from sotun.provision_requests where tenant_id = $1")
        .bind(a.tenant_id)
        .execute(&h.owner)
        .await
        .unwrap();
}

fn cfg_from(env: &str, owner: bool) -> Config {
    Config::from_lookup(|k| match k {
        "SOTUN_DATABASE_URL" => Some("postgres://app@h/db".into()),
        "SOTUN_OWNER_DATABASE_URL" if owner => Some("postgres://owner@h/db".into()),
        "SOTUN_ENV" => Some(env.into()),
        _ => None,
    })
    .expect("config")
}

#[test]
fn serve_drops_the_owner_url_and_refuses_the_opt_in_in_prod() {
    // default: the owner URL is dropped before the kernel is built
    for env in ["dev", "prod"] {
        let c = serve_config(cfg_from(env, true), false).expect("serve config");
        assert_eq!(c.owner_url(), None, "{env}: owner URL stripped");
    }
    // opt-in (SOTUN_SERVE_WITH_OWNER=1): dev keeps it, prod refuses to start
    let c = serve_config(cfg_from("dev", true), true).expect("dev opt-in");
    assert_eq!(c.owner_url(), Some("postgres://owner@h/db"));
    let e = serve_config(cfg_from("prod", true), true).expect_err("prod opt-in is refused");
    assert_eq!(e.code, "config.invalid", "{e:?}");
    assert_eq!(cfg_from("prod", true).env, RunEnv::Prod);
}

// ------------------------------------------------------------------------------------ SEC-9c

const SCOPED: &str = r#"
permit:
  - roles: [member]
    capabilities: ["ledger.entry.get", "ledger.entry.list"]
  - roles: [member]
    capabilities: ["ledger.line.list", "ledger.line.get", "ledger.line.create", "ledger.line.update", "ledger.line.delete", "ledger.line.restore"]
    when: { owner: true }
"#;

async fn ledger(
    h: &Harness,
    a: &Actor,
    method: Method,
    rest: &str,
    v: Option<i64>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let ifm = v.map(|v| format!("\"{v}\""));
    let hdrs: Vec<(&str, &str)> = ifm
        .as_deref()
        .map(|s| ("if-match", s))
        .into_iter()
        .collect();
    let (s, _, r) = h
        .send(
            method,
            &Harness::url(a, &format!("ledger/{rest}")),
            Some(&a.token),
            &hdrs,
            body,
        )
        .await;
    (s, r)
}

#[tokio::test]
async fn updating_a_child_you_do_not_own_is_not_found_and_leaves_the_parent_alone() {
    let Some(h) = harness!() else { return };
    let mut cfg = h.cfg.clone();
    cfg.apps_dir = ledger_dir(Some(SCOPED));
    let l = rebuild(&h, cfg);
    let o = l.actor("sec9c-o").await;
    let m = l.member(&o, "sec9c-m", &["member"]).await;

    let (s, e) = ledger(
        &l,
        &o,
        Method::POST,
        "entry",
        None,
        Some(json!({ "memo": "E" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let e_id = e["id"].as_str().unwrap().to_string();
    let (s, line) = ledger(
        &l,
        &o,
        Method::POST,
        "line",
        None,
        Some(json!({ "entry": e_id, "amount": "5.00" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{line}");
    let line_id = line["id"].as_str().unwrap().to_string();

    // control: the member edits a line of their own
    let (s, mine) = ledger(
        &l,
        &m,
        Method::POST,
        "line",
        None,
        Some(json!({ "entry": e_id, "amount": "1.00" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{mine}");
    let mine_id = mine["id"].as_str().unwrap();
    let mv = version(&l, &m, &format!("line/{mine_id}")).await;
    let (s, r) = ledger(
        &l,
        &m,
        Method::PATCH,
        &format!("line/{mine_id}"),
        Some(mv),
        Some(json!({ "amount": "2.00" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{r}");

    // someone else's line while the entry is open: not found
    let v = Some(version(&l, &o, &format!("line/{line_id}")).await);
    let (s, r) = ledger(
        &l,
        &m,
        Method::PATCH,
        &format!("line/{line_id}"),
        v,
        Some(json!({ "amount": "9.00" })),
    )
    .await;
    assert_eq!(
        (s, r["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("record.not_found")),
        "{r}"
    );

    // a line the owner deleted: a stranger cannot restore it either
    let (s, gone) = ledger(
        &l,
        &o,
        Method::POST,
        "line",
        None,
        Some(json!({ "entry": e_id, "amount": "3.00" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{gone}");
    let gone_id = gone["id"].as_str().unwrap().to_string();
    let gv = version(&l, &o, &format!("line/{gone_id}")).await;
    let (s, r) = ledger(
        &l,
        &o,
        Method::DELETE,
        &format!("line/{gone_id}"),
        Some(gv),
        None,
    )
    .await;
    assert!(s.is_success(), "owner delete: {s} {r}");

    // post the entry: its lines are locked ("parent not editable"), which a stranger must not learn
    let (s, p) = ledger(
        &l,
        &o,
        Method::PATCH,
        &format!("entry/{e_id}"),
        Some(version(&l, &o, &format!("entry/{e_id}")).await),
        Some(json!({ "status": "posted" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    let (s, r) = ledger(
        &l,
        &m,
        Method::PATCH,
        &format!("line/{line_id}"),
        v,
        Some(json!({ "amount": "9.00" })),
    )
    .await;
    assert_eq!(
        (s, r["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("record.not_found")),
        "no parent leak: {r}"
    );
    let (s, r) = ledger(&l, &m, Method::DELETE, &format!("line/{line_id}"), v, None).await;
    assert_eq!(
        (s, r["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("record.not_found")),
        "delete: {r}"
    );
    let (s, r) = ledger(
        &l,
        &m,
        Method::POST,
        &format!("line/{gone_id}/restore"),
        None,
        None,
    )
    .await;
    assert_eq!(
        (s, r["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("record.not_found")),
        "restore: {r}"
    );
}

#[tokio::test]
async fn the_parent_row_is_never_locked_for_a_child_outside_the_scope() {
    let Some(h) = harness!() else { return };
    let mut cfg = h.cfg.clone();
    cfg.apps_dir = ledger_dir(Some(SCOPED));
    let l = rebuild(&h, cfg);
    let o = l.actor("sec9c-lo").await;
    let m = l.member(&o, "sec9c-lm", &["member"]).await;
    let (_, e) = ledger(
        &l,
        &o,
        Method::POST,
        "entry",
        None,
        Some(json!({ "memo": "E" })),
    )
    .await;
    let e_id = e["id"].as_str().unwrap().to_string();
    let (s, line) = ledger(
        &l,
        &o,
        Method::POST,
        "line",
        None,
        Some(json!({ "entry": e_id, "amount": "5.00" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{line}");
    let line_id = line["id"].as_str().unwrap().to_string();

    // another connection holds the parent: a request that tried to lock it would wait here
    let schema = format!("t_{}", o.tenant_id.simple());
    let lock =
        format!("select 1 from \"{schema}\".\"ledger_entry\" where id = '{e_id}'::uuid for update");
    let mut held = h.owner.begin().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(lock.clone()))
        .execute(&mut *held)
        .await
        .unwrap();
    let path = format!("line/{line_id}");
    let call = ledger(
        &l,
        &m,
        Method::PATCH,
        &path,
        Some(version(&l, &o, &path).await),
        Some(json!({ "amount": "9.00" })),
    );
    let (s, r) = tokio::time::timeout(Duration::from_secs(6), call)
        .await
        .expect("answered without waiting for the parent lock");
    assert_eq!(
        (s, r["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("record.not_found")),
        "{r}"
    );
    held.rollback().await.unwrap();

    // and nothing is left locked afterwards
    let mut other = h.owner.begin().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("{lock} nowait")))
        .execute(&mut *other)
        .await
        .expect("parent row is free");
    other.rollback().await.unwrap();
}

/// The current version of a ledger record (read as its workspace owner).
async fn version(h: &Harness, a: &Actor, rest: &str) -> i64 {
    let (s, v) = ledger(h, a, Method::GET, rest, None, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["version"].as_i64().expect("version")
}

/// A blank owner url is the same as none: the store must never try to connect with it.
#[tokio::test]
async fn a_blank_owner_url_counts_as_no_owner() {
    let Some(h) = harness!() else { return };
    let (apps, _) = sotun_server::load_apps(&h.cfg.apps_dir).expect("apps");
    for blank in ["", "   "] {
        let s = PgStore::new(h.pool.clone(), Some(blank.to_string()), apps.clone());
        let e = s.plan_tenant(Uuid::new_v4()).await.expect_err("no owner");
        assert_eq!(e.code, "store.owner_unavailable", "{blank:?}: {e:?}");
    }
}

/// The server (no owner) lists the tenants that have a schema: it reads pg_namespace on the
/// runtime pool, so the delegated mode does not break tenant iteration (scheduler, MCP).
#[tokio::test]
async fn a_store_without_owner_lists_provisioned_tenants() {
    let Some(h) = harness!() else { return };
    let a = h.actor("prov-t").await;
    h.customer(&a, "first").await;
    let (apps, _) = sotun_server::load_apps(&h.cfg.apps_dir).expect("apps");
    let s = PgStore::new(h.pool.clone(), None, apps);
    let t = s.tenant_schemas().await.expect("tenants");
    assert!(t.contains(&a.tenant_id), "listed without an owner url");
}
