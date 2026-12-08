//! WASM plugin hooks (M8) through the HTTP door, against a real Postgres: before/after hooks on
//! the write verbs and on a workflow transition, `read_record`, limits and failure modes, import.
//! The example plugin is `tests/fixtures/plugapps/plugdemo/plugins/guard.wat` (text format).
//! Database tests skip without `SOTUN_TEST_DATABASE_URL`; the start-up checks need no database.
mod common;

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use common::{Actor, Harness, plugapps};
use serde_json::{Value, json};
use sotun_core::{Config, RunEnv};
use sotun_server::build_kernel;

macro_rules! plug {
    () => {{
        let h = Harness::with_apps(plugapps()).await;
        if h.is_none() {
            common::skip(module_path!());
        }
        h
    }};
}

fn path(a: &Actor, rest: &str) -> String {
    Harness::url(a, &format!("plugdemo/{rest}"))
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

async fn ok(h: &Harness, a: &Actor, model: &str, body: Value) -> Value {
    let (s, v) = post(h, a, model, body).await;
    assert_eq!(s, StatusCode::CREATED, "create {model}: {v}");
    v
}

async fn patch(
    h: &Harness,
    a: &Actor,
    model: &str,
    rec: &Value,
    body: Value,
) -> (StatusCode, Value) {
    let (s, _, v) = h
        .send(
            Method::PATCH,
            &path(a, &format!("{model}/{}", rec["id"].as_str().unwrap())),
            Some(&a.token),
            &[("if-match", &format!("\"{}\"", rec["version"]))],
            Some(body),
        )
        .await;
    (s, v)
}

async fn delete(h: &Harness, a: &Actor, model: &str, rec: &Value) -> (StatusCode, Value) {
    let (s, _, v) = h
        .send(
            Method::DELETE,
            &path(a, &format!("{model}/{}", rec["id"].as_str().unwrap())),
            Some(&a.token),
            &[("if-match", &format!("\"{}\"", rec["version"]))],
            None,
        )
        .await;
    (s, v)
}

async fn restore(h: &Harness, a: &Actor, model: &str, rec: &Value) -> (StatusCode, Value) {
    let (s, _, v) = h
        .send(
            Method::POST,
            &path(
                a,
                &format!("{model}/{}/restore", rec["id"].as_str().unwrap()),
            ),
            Some(&a.token),
            &[],
            None,
        )
        .await;
    (s, v)
}

async fn fetch(h: &Harness, a: &Actor, model: &str, rec: &Value) -> Value {
    let (s, v) = h
        .get(
            a,
            &path(a, &format!("{model}/{}", rec["id"].as_str().unwrap())),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

async fn list(h: &Harness, a: &Actor, model: &str) -> Vec<Value> {
    let (s, v) = h.get(a, &path(a, model)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["items"].as_array().cloned().unwrap_or_default()
}

/// The first field error of a refused write.
fn first_error(v: &Value) -> &Value {
    assert_eq!(v["code"], "validation.failed", "{v}");
    &v["errors"][0]
}

#[tokio::test]
async fn a_before_hook_refuses_a_write_with_a_located_error_from_its_catalogue() {
    let Some(h) = plug!() else { return };
    let a = h.actor("pgrefuse").await;
    let (s, v) = post(&h, &a, "item", json!({ "name": "bad" })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    let e = first_error(&v);
    assert_eq!(e["code"], "plugin.bad_name");
    assert_eq!(e["path"], "/fields/name");
    assert_eq!(e["message"], "That name is not allowed");
    assert!(
        list(&h, &a, "item").await.is_empty(),
        "a refused write stores nothing"
    );
}

#[tokio::test]
async fn a_before_hook_sets_a_field_the_caller_may_not_write() {
    let Some(h) = plug!() else { return };
    let a = h.actor("pgset").await;
    let item = ok(&h, &a, "item", json!({ "name": "first" })).await;
    assert_eq!(item["code"], "AUTO", "{item}");
    assert_eq!(item["version"], 1);
    assert_eq!(fetch(&h, &a, "item", &item).await["code"], "AUTO");

    // `code` is readonly for callers, so a caller cannot choose it
    let (s, v) = post(&h, &a, "item", json!({ "name": "second", "code": "MINE" })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
}

#[tokio::test]
async fn an_update_hook_sees_the_merged_record_and_overrides_what_it_writes() {
    let Some(h) = plug!() else { return };
    let a = h.actor("pgupd").await;
    let item = ok(&h, &a, "item", json!({ "name": "one" })).await;
    let (s, upd) = patch(
        &h,
        &a,
        "item",
        &item,
        json!({ "name": "two", "note": "mine" }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{upd}");
    assert_eq!(upd["version"], 2);
    assert_eq!(upd["name"], "two");
    assert_eq!(upd["note"], "touched", "the hook's value wins: {upd}");
    assert_eq!(upd["code"], "AUTO");
}

#[tokio::test]
async fn read_record_obeys_the_reads_list_and_the_callers_own_access() {
    let Some(h) = plug!() else { return };
    let owner = h.actor("pgread").await;
    let staff = h
        .member(&owner, "staff", &["member", "plugdemo.staff"])
        .await;
    let plain = h.member(&owner, "plain", &["member"]).await;
    let product = ok(&h, &staff, "product", json!({ "name": "Bolt" })).await;
    let vault = ok(&h, &staff, "vault", json!({ "name": "Gold" })).await;
    let pid = product["id"].as_str().unwrap();

    // found
    let item = ok(&h, &staff, "item", json!({ "name": "reader" })).await;
    let (s, v) = patch(
        &h,
        &staff,
        "item",
        &item,
        json!({ "probe": "product", "target": pid }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["note"], "read ok");

    // missing id and a value that is no id at all
    for target in ["11111111-2222-3333-4444-555555555555", "x"] {
        let (s, e) = patch(&h, &staff, "item", &v, json!({ "target": target })).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
        let e = first_error(&e);
        assert_eq!(e["code"], "plugin.not_found");
        assert_eq!(e["path"], "/fields/target");
        assert_eq!(e["message"], "The referenced record does not exist");
    }

    // a model that the plugin did not list in `reads` is out of reach, whoever asks
    let (s, e) = patch(
        &h,
        &staff,
        "item",
        &v,
        json!({ "probe": "vault", "target": vault["id"] }),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(first_error(&e)["code"], "plugin.denied");

    // a listed model still follows the caller's access: `plain` may not read products
    let mine = ok(&h, &plain, "item", json!({ "name": "snoop" })).await;
    let (s, e) = patch(
        &h,
        &plain,
        "item",
        &mine,
        json!({ "probe": "product", "target": pid }),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(first_error(&e)["code"], "plugin.denied");
    assert_eq!(first_error(&e)["message"], "You may not read that record");
}

#[tokio::test]
async fn delete_and_restore_hooks_can_refuse() {
    let Some(h) = plug!() else { return };
    let a = h.actor("pgdel").await;

    let keep = ok(&h, &a, "item", json!({ "name": "keep" })).await;
    let (s, e) = delete(&h, &a, "item", &keep).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    let e = first_error(&e);
    assert_eq!(e["code"], "plugin.keep");
    assert_eq!(
        e["message"], "kept by the plugin",
        "the guest's own message"
    );
    assert_eq!(list(&h, &a, "item").await.len(), 1, "still there");

    let gone = ok(&h, &a, "item", json!({ "name": "gone" })).await;
    let (s, v) = delete(&h, &a, "item", &gone).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, e) = restore(&h, &a, "item", &gone).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(first_error(&e)["code"], "plugin.no_restore");
    let names: Vec<_> = list(&h, &a, "item")
        .await
        .iter()
        .map(|r| r["name"].clone())
        .collect();
    assert_eq!(
        names,
        vec![json!("keep")],
        "the refused restore left it archived"
    );
}

#[tokio::test]
async fn a_transition_hook_guards_the_move_and_sets_fields_with_it() {
    let Some(h) = plug!() else { return };
    let a = h.actor("pgwf").await;
    let mut item = ok(&h, &a, "item", json!({ "name": "job" })).await;

    for qty in [None, Some(0)] {
        if let Some(q) = qty {
            let (s, v) = patch(&h, &a, "item", &item, json!({ "qty": q })).await;
            assert_eq!(s, StatusCode::OK, "{v}");
            item = v;
        }
        let (s, e) = h
            .call(
                &a,
                "plugdemo.item.finish",
                json!({ "id": item["id"], "version": item["version"] }),
            )
            .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
        let e = first_error(&e);
        assert_eq!(e["code"], "plugin.empty_qty");
        assert_eq!(e["path"], "/fields/qty");
        assert_eq!(fetch(&h, &a, "item", &item).await["status"], "open");
    }

    let (s, v) = patch(&h, &a, "item", &item, json!({ "qty": 3 })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // the after hook of this transition traps; the move has already happened and stays
    let (s, done) = h
        .call(
            &a,
            "plugdemo.item.finish",
            json!({ "id": v["id"], "version": v["version"] }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{done}");
    assert_eq!(done["status"], "done");
    assert_eq!(done["note"], "finished");
    assert_eq!(fetch(&h, &a, "item", &done).await["note"], "finished");
}

#[tokio::test]
async fn a_failing_hook_aborts_the_write_by_default() {
    let Some(h) = plug!() else { return };
    let a = h.actor("pgfail").await;

    // a trap in a before hook
    let (s, v) = post(&h, &a, "trap", json!({ "name": "t" })).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{v}");
    assert_eq!(v["code"], "plugin.failed");
    assert!(list(&h, &a, "trap").await.is_empty());

    // running out of fuel
    let crash = ok(&h, &a, "crash", json!({ "name": "c" })).await;
    let (s, v) = patch(&h, &a, "crash", &crash, json!({ "name": "c2" })).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{v}");
    assert_eq!(v["code"], "plugin.failed");
    assert!(
        v["detail"].as_str().unwrap_or("").contains("fuel"),
        "the detail names the cause: {v}"
    );
    assert_eq!(fetch(&h, &a, "crash", &crash).await["name"], "c");

    // exceeding the time limit
    let t = Instant::now();
    let (s, v) = delete(&h, &a, "crash", &crash).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{v}");
    assert_eq!(v["code"], "plugin.failed");
    assert!(t.elapsed() < Duration::from_secs(3), "the limit cut it off");
    assert_eq!(list(&h, &a, "crash").await.len(), 1, "not deleted");
}

#[tokio::test]
async fn on_failure_skip_and_after_hooks_never_break_the_write() {
    let Some(h) = plug!() else { return };
    let a = h.actor("pgskip").await;

    // before: `boom` traps and is skipped, `stamp` still runs; after: `spin` runs into its
    // 150 ms time limit and the create still succeeds
    let t = Instant::now();
    let soft = ok(&h, &a, "soft", json!({ "name": "s" })).await;
    assert!(
        t.elapsed() >= Duration::from_millis(100),
        "the after hook ran inline until its time limit ({:?})",
        t.elapsed()
    );
    let meta = &soft["meta"];
    assert_eq!(meta["abi"], 1, "{soft}");
    assert_eq!(meta["app"], "plugdemo");
    assert_eq!(meta["model"], "soft");
    assert_eq!(meta["op"], "create");
    assert_eq!(meta["phase"], "before");
    assert_eq!(meta["plugin"], "plugdemo.lenient");
    assert_eq!(meta["tenant"], json!(a.tenant_id.to_string()));
    assert_eq!(meta["id"], Value::Null, "a new record has no id yet");

    // after update: a trapping hook is ignored
    let (s, v) = patch(&h, &a, "soft", &soft, json!({ "name": "s2" })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["name"], "s2");
}

#[tokio::test]
async fn import_runs_the_hooks_row_by_row() {
    let Some(h) = plug!() else { return };
    let a = h.actor("pgimp").await;
    let (s, r) = h
        .call(
            &a,
            "plugdemo.item.import",
            json!({ "format": "json", "data": [{ "name": "bad" }, { "name": "fine" }] }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["created"], 1, "{r}");
    assert_eq!(r["failed"], 1, "{r}");
    assert!(r["errors"].to_string().contains("plugin.bad_name"), "{r}");
    let rows = list(&h, &a, "item").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["code"], "AUTO", "the hook ran for the imported row");
}

// ---------------------------------------------------------------- start-up, no database needed

fn lazy_cfg(apps_dir: std::path::PathBuf) -> Config {
    Config {
        database_url: "postgres://u:p@127.0.0.1:1/none".into(),
        owner_database_url: "postgres://u:p@127.0.0.1:1/none".into(),
        bind: "127.0.0.1:0".parse().unwrap(),
        data_dir: std::env::temp_dir().join("sotun-test-data"),
        apps_dir,
        env: RunEnv::Dev,
        public_url: "http://localhost".into(),
        trust_proxy: false,
        max_tenants_per_user: 0,
    }
}

/// A copy of the demo app whose `plugins/guard.wat` is replaced by `wat`.
fn app_with_module(tag: &str, wat: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("sotun-plugin-{tag}-{}", std::process::id()));
    let dst = root.join("plugdemo");
    let src = plugapps().join("plugdemo");
    std::fs::create_dir_all(dst.join("plugins")).unwrap();
    for f in ["app.yaml", "policies.yaml"] {
        std::fs::copy(src.join(f), dst.join(f)).unwrap();
    }
    for e in std::fs::read_dir(src.join("plugins")).unwrap() {
        let p = e.unwrap().path();
        std::fs::copy(&p, dst.join("plugins").join(p.file_name().unwrap())).unwrap();
    }
    std::fs::write(dst.join("plugins/guard.wat"), wat).unwrap();
    root
}

#[tokio::test]
async fn a_module_that_does_not_compile_stops_the_start_with_its_path() {
    let dir = app_with_module("broken", "(module (func");
    let pool = sqlx::PgPool::connect_lazy("postgres://u:p@127.0.0.1:1/none").unwrap();
    let err = build_kernel(&lazy_cfg(dir), &pool)
        .err()
        .expect("must not start");
    assert_eq!(err.code, "validation.failed", "{err:?}");
    let e = err
        .errors
        .iter()
        .find(|e| e.code == "plugin.module_invalid")
        .unwrap_or_else(|| panic!("no plugin.module_invalid in {err:?}"));
    assert!(e.path.ends_with("plugins/guard.yaml/module"), "{}", e.path);
}

#[tokio::test]
async fn a_module_without_the_hooked_function_stops_the_start() {
    let dir = app_with_module(
        "noexport",
        r#"(module (memory (export "memory") 1) (func (export "on_create") (result i32) (i32.const 0)))"#,
    );
    let pool = sqlx::PgPool::connect_lazy("postgres://u:p@127.0.0.1:1/none").unwrap();
    let err = build_kernel(&lazy_cfg(dir), &pool)
        .err()
        .expect("must not start");
    let e = err
        .errors
        .iter()
        .find(|e| e.code == "plugin.module_invalid")
        .unwrap_or_else(|| panic!("no plugin.module_invalid in {err:?}"));
    assert!(
        e.message.contains("on_update"),
        "names the missing export: {}",
        e.message
    );
}

#[test]
fn the_model_ceilings_match_the_runtime_ceilings() {
    use sotun_model::plugin as m;
    assert_eq!(m::PLUGIN_ABI, sotun_wasm::ABI_VERSION);
    assert_eq!(m::MAX_FUEL, sotun_wasm::MAX_FUEL);
    assert_eq!(m::MAX_TIMEOUT_MS, sotun_wasm::MAX_TIMEOUT_MS);
    assert_eq!(
        m::MAX_MEMORY_MB as usize * 1024 * 1024,
        sotun_wasm::MAX_MEMORY_BYTES
    );
    assert_eq!(m::MAX_READS, sotun_wasm::MAX_READS);
}
#[tokio::test]
async fn read_record_never_crosses_a_tenant_boundary() {
    let Some(h) = plug!() else { return };
    let owner = h.actor("pgtenanta").await;
    let staff = h
        .member(&owner, "staff", &["member", "plugdemo.staff"])
        .await;
    let other = h.actor("pgtenantb").await;
    let other_staff = h
        .member(&other, "staff", &["member", "plugdemo.staff"])
        .await;
    // a product that belongs to the other tenant, and a valid id from the point of view of tenant A
    let foreign = ok(&h, &other_staff, "product", json!({ "name": "Theirs" })).await;
    let item = ok(&h, &staff, "item", json!({ "name": "snoop" })).await;
    let (s, e) = patch(
        &h,
        &staff,
        "item",
        &item,
        json!({ "probe": "product", "target": foreign["id"] }),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    let code = first_error(&e)["code"].clone();
    assert!(
        code == "plugin.not_found" || code == "plugin.denied",
        "a foreign record must look absent or denied, got {e}"
    );
    // the same read inside the owning tenant works, so the refusal above is about isolation
    let own = ok(&h, &other_staff, "item", json!({ "name": "own" })).await;
    let (s, v) = patch(
        &h,
        &other_staff,
        "item",
        &own,
        json!({ "probe": "product", "target": foreign["id"] }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["note"], "read ok");
}
