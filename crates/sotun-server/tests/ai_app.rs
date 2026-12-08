//! App-from-prompt: an agent writes an app definition and installs it, all through MCP tools.
//! `sotun.app.draft` validates, `sotun.app.apply` shows the DDL diff (dry run) and, for a
//! platform operator, installs. Real applies run against a private copy of the apps folder.
mod common;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sotun_server::{AppState, build_kernel, router};

use common::{Actor, Harness, uniq};

/// A private apps folder under the system temp dir, removed when the test ends (it is only ever
/// this test's own copy).
struct Scratch(PathBuf);

impl std::ops::Deref for Scratch {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A harness whose apps folder is a private writable copy of the `shop` fixture.
async fn harness_in_copy() -> Option<(Harness, Scratch)> {
    let mut h = Harness::new().await?;
    let dir = std::env::temp_dir().join(format!("sotun-aiapp-{}", uniq()));
    copy_dir(&h.cfg.apps_dir, &dir);
    h.cfg.apps_dir = dir.clone();
    rebuild(&mut h);
    Some((h, Scratch(dir)))
}

fn rebuild(h: &mut Harness) {
    let kernel = build_kernel(&h.cfg, &h.pool).expect("kernel");
    let mcp = sotun_mcp::McpServer::new(kernel.clone());
    h.state = AppState {
        pool: h.pool.clone(),
        cfg: h.cfg.clone(),
        kernel,
        mcp,
    };
    h.app = router(h.state.clone());
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), target).unwrap();
        }
    }
}

/// One `tools/call`; returns `(is_error, parsed content)`.
async fn tool(h: &Harness, a: &Actor, name: &str, args: Value) -> (bool, Value) {
    let msg = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": args } });
    let (_, r) = h.mcp(&a.slug, &a.token, msg).await;
    let r = r.expect("an answer");
    let res = &r["result"];
    assert!(res.is_object(), "protocol error: {r}");
    let text = res["content"][0]["text"].as_str().unwrap_or("null");
    let body = serde_json::from_str(text).unwrap_or(Value::String(text.into()));
    (res["isError"] == true, body)
}

async fn ok(h: &Harness, a: &Actor, name: &str, args: Value) -> Value {
    let (err, v) = tool(h, a, name, args).await;
    assert!(!err, "{name} failed: {v}");
    v
}

async fn fails(h: &Harness, a: &Actor, name: &str, args: Value) -> Value {
    let (err, v) = tool(h, a, name, args).await;
    assert!(err, "{name} should have failed: {v}");
    v
}

/// Grant the operator flag and return the same user on a session: an API token never carries
/// operator power (SEC-2), so a real apply needs a session.
async fn make_operator(h: &Harness, a: &Actor) -> Actor {
    sotun_auth::service::set_operator(&h.pool, &a.email, true)
        .await
        .unwrap();
    let token = sotun_auth::service::open_session(&h.pool, a.user_id, None, None)
        .await
        .expect("session");
    Actor { token, ..a.clone() }
}

fn error_paths(problem: &Value) -> Vec<String> {
    problem["errors"]
        .as_array()
        .map(|e| {
            e.iter()
                .filter_map(|x| x["path"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

const NOTES_APP: &str = "app: notes\nversion: 0.1.0\ntitle: { en: Notes }\nmodels:\n  note:\n    title: { en: Note }\n    display: title\n    fields:\n      title: { type: string, required: true, max: 120 }\n      body:  { type: text }\n";

fn notes() -> Value {
    json!({ "app.yaml": NOTES_APP })
}

fn notes_with(extra_field: &str) -> Value {
    json!({ "app.yaml": format!("{NOTES_APP}      {extra_field}\n").replace("0.1.0", "0.2.0") })
}

fn read(dir: &Path, rel: &str) -> String {
    std::fs::read_to_string(dir.join(rel)).unwrap_or_default()
}

// ---------------------------------------------------------------- tools exist

#[tokio::test]
async fn the_authoring_tools_are_listed_for_agents() {
    let Some(h) = harness!() else { return };
    let a = h.actor("aitl").await;
    let (_, r) = h
        .mcp(
            &a.slug,
            &a.token,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
        )
        .await;
    let r = r.unwrap();
    let names: Vec<&str> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for n in [
        "sotun__app__list",
        "sotun__app__describe",
        "sotun__app__source",
        "sotun__app__draft",
        "sotun__app__apply",
        "sotun__model__list",
        "sotun__model__describe",
    ] {
        assert!(names.contains(&n), "{n} missing from {names:?}");
    }
}

// ---------------------------------------------------------------- draft

#[tokio::test]
async fn draft_accepts_a_valid_new_app_and_writes_nothing() {
    let Some((h, dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aid1").await;
    let v = ok(&h, &a, "sotun__app__draft", json!({ "files": notes() })).await;
    assert_eq!(v["ok"], true);
    assert_eq!(v["app"], "notes");
    assert_eq!(v["counts"]["models"], 1);
    assert_eq!(v["change"]["new_app"], true);
    assert_eq!(v["change"]["models"]["added"], json!(["note"]));
    assert!(v["installed_version"].is_null());
    assert!(!dir.join("notes").exists(), "a draft must not write");
}

#[tokio::test]
async fn draft_reports_precise_paths_for_a_bad_definition() {
    let Some((h, _dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aid2").await;
    let bad = "app: notes\nversion: 0.1.0\ntitle: { en: Notes }\nmodels:\n  note:\n    title: { en: Note }\n    fields:\n      title: { type: strng }\n";
    let p = fails(
        &h,
        &a,
        "sotun__app__draft",
        json!({ "files": { "app.yaml": bad } }),
    )
    .await;
    assert_eq!(p["code"], "validation.failed", "{p}");
    let paths = error_paths(&p);
    assert!(
        paths.iter().any(|x| x.starts_with("apps/notes/app.yaml")),
        "paths carry the file: {paths:?}"
    );

    // a reference to a model that does not exist is found by the cross-check
    let dangling = NOTES_APP.to_string() + "      owner: { type: ref, to: ghost }\n";
    let p = fails(
        &h,
        &a,
        "sotun__app__draft",
        json!({ "files": { "app.yaml": dangling } }),
    )
    .await;
    assert_eq!(p["code"], "validation.failed", "{p}");
    assert!(
        p["errors"].to_string().contains("ghost"),
        "the error names the missing model: {p}"
    );
}

#[tokio::test]
async fn draft_rejects_unknown_files_bad_names_and_wrong_shapes() {
    let Some((h, _dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aid3").await;
    let p = fails(
        &h,
        &a,
        "sotun__app__draft",
        json!({ "files": { "app.yaml": NOTES_APP, "oops.yaml": "x: 1" } }),
    )
    .await;
    assert!(
        p["errors"].to_string().contains("definition.unknown_file"),
        "{p}"
    );

    let p = fails(
        &h,
        &a,
        "sotun__app__draft",
        json!({ "files": { "app.yaml": NOTES_APP, "models/bad name.yaml": "x" } }),
    )
    .await;
    assert!(
        p["errors"].to_string().contains("definition.bad_file_name"),
        "{p}"
    );

    let p = fails(
        &h,
        &a,
        "sotun__app__draft",
        json!({ "files": { "app.yaml": 5 } }),
    )
    .await;
    assert_eq!(error_paths(&p), vec!["/files/app.yaml"], "{p}");

    let p = fails(&h, &a, "sotun__app__draft", json!({})).await;
    assert_eq!(error_paths(&p), vec!["/files"], "{p}");

    let big = "a".repeat(300 * 1024);
    let p = fails(
        &h,
        &a,
        "sotun__app__draft",
        json!({ "files": { "app.yaml": big } }),
    )
    .await;
    assert!(
        p["errors"]
            .to_string()
            .contains("definition.file_too_large"),
        "{p}"
    );

    // `files` holds no app.yaml at all
    let p = fails(
        &h,
        &a,
        "sotun__app__draft",
        json!({ "files": { "models/x.yaml": "a: 1" } }),
    )
    .await;
    assert_eq!(p["code"], "validation.failed", "{p}");
}

#[tokio::test]
async fn draft_shows_what_changes_against_the_installed_version() {
    let Some((h, _dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aid4").await;
    let src = ok(&h, &a, "sotun__app__source", json!({ "app": "shop" })).await;
    let mut files = src["files"].clone();
    let app = files["app.yaml"]
        .as_str()
        .unwrap()
        .replace("version: 0.1.0", "version: 0.2.0")
        .replace(
            "      vip:          { type: bool, default: false }",
            "      vip:          { type: bool, default: false }\n      phone:        { type: string, max: 30 }",
        );
    files["app.yaml"] = json!(app);
    let v = ok(&h, &a, "sotun__app__draft", json!({ "files": files })).await;
    assert_eq!(v["installed_version"], "0.1.0");
    assert_eq!(v["change"]["version"]["to"], "0.2.0");
    assert_eq!(v["change"]["new_app"], false);
    assert_eq!(
        v["change"]["models"]["changed"]["customer"]["fields_added"],
        json!(["phone"])
    );
    assert_eq!(v["change"]["policies"], Value::Null, "policies untouched");
}

#[tokio::test]
async fn authoring_is_for_workspace_admins_only() {
    let Some((h, _dir)) = harness_in_copy().await else {
        return;
    };
    let owner = h.actor("aia").await;
    let member = h.member(&owner, "aiam", &["member"]).await;
    for (tool_name, args) in [
        ("sotun__app__draft", json!({ "files": notes() })),
        ("sotun__app__apply", json!({ "files": notes() })),
        ("sotun__app__source", json!({ "app": "shop" })),
    ] {
        let p = fails(&h, &member, tool_name, args).await;
        assert_eq!(p["status"], 403, "{tool_name}: {p}");
        // apply and source are admin tier: the kernel refuses them before policy is asked
        let want = if tool_name == "sotun__app__draft" {
            "authz.denied"
        } else {
            "authz.admin_required"
        };
        assert_eq!(p["code"], want, "{tool_name}: {p}");
    }
}

// ---------------------------------------------------------------- read tools

#[tokio::test]
async fn any_member_can_list_and_describe_apps_and_models() {
    let Some((h, _dir)) = harness_in_copy().await else {
        return;
    };
    let owner = h.actor("aid5").await;
    let member = h.member(&owner, "aid5m", &["member"]).await;

    let l = ok(&h, &member, "sotun__app__list", json!({})).await;
    let shop = l["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["app"] == "shop")
        .expect("shop is listed");
    assert_eq!(shop["restart_required"], false);
    assert!(
        shop["models"]
            .as_array()
            .unwrap()
            .contains(&json!("customer"))
    );

    let d = ok(
        &h,
        &member,
        "sotun__app__describe",
        json!({ "app": "shop" }),
    )
    .await;
    assert_eq!(d["app"], "shop");
    assert!(
        d.get("policies").is_none(),
        "policies stay out of describe: {d}"
    );
    assert_eq!(d["has_policies"], true);

    let m = ok(&h, &member, "sotun__model__list", json!({ "app": "shop" })).await;
    let customer = m["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["model"] == "customer")
        .unwrap();
    assert_eq!(customer["callable"], true);
    assert!(
        customer["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("shop.customer.create"))
    );

    let md = ok(
        &h,
        &member,
        "sotun__model__describe",
        json!({ "app": "shop", "model": "order" }),
    )
    .await;
    assert_eq!(md["table"], "shop_order");
    assert_eq!(md["workflow"]["model"], "order");
    assert!(md["definition"]["fields"]["number"].is_object());
    assert!(
        md["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == "shop.order.place")
    );

    let p = fails(
        &h,
        &member,
        "sotun__app__describe",
        json!({ "app": "nope" }),
    )
    .await;
    assert_eq!(p["code"], "app.not_found");
    assert!(
        p["detail"].as_str().unwrap().contains("shop"),
        "lists the known apps: {p}"
    );
    let p = fails(
        &h,
        &member,
        "sotun__model__describe",
        json!({ "app": "shop", "model": "nope" }),
    )
    .await;
    assert_eq!(p["code"], "model.not_found");
    assert!(p["detail"].as_str().unwrap().contains("customer"), "{p}");
}

#[tokio::test]
async fn source_returns_the_files_as_written_and_refuses_odd_names() {
    let Some((h, dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aid6").await;
    let v = ok(&h, &a, "sotun__app__source", json!({ "app": "shop" })).await;
    assert_eq!(v["files"]["app.yaml"], read(&dir, "shop/app.yaml"));
    assert!(v["files"]["policies.yaml"].is_string());
    for bad in ["../shop", "shop/../shop", ".history", "/etc"] {
        let p = fails(&h, &a, "sotun__app__source", json!({ "app": bad })).await;
        assert_eq!(p["code"], "app.not_found", "{bad}: {p}");
    }
}

// ---------------------------------------------------------------- apply

#[tokio::test]
async fn apply_defaults_to_a_dry_run_that_shows_the_ddl() {
    let Some((h, dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aip1").await;
    h.customer(&a, "warm-up").await; // the shop tables exist in this workspace
    let v = ok(&h, &a, "sotun__app__apply", json!({ "files": notes() })).await;
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["applied"], false);
    assert_eq!(v["change"]["new_app"], true);
    assert_eq!(v["plan"]["up_to_date"], false);
    assert_eq!(v["plan"]["destructive"], false);
    let sql = v["plan"]["sql"].as_str().unwrap();
    assert!(
        sql.contains("notes_note"),
        "the DDL names the new table: {sql}"
    );
    assert!(
        v["plan"]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["kind"] != "destructive"),
        "{v}"
    );
    assert!(!dir.join("notes").exists(), "a dry run must not write");
    // the dry run did not migrate: a second one shows the same work
    let again = ok(
        &h,
        &a,
        "sotun__app__apply",
        json!({ "files": notes(), "dry_run": true }),
    )
    .await;
    assert_eq!(again["plan"]["sql"], v["plan"]["sql"]);
}

#[tokio::test]
async fn a_real_apply_needs_a_platform_operator() {
    let Some((h, dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aip2").await;
    let p = fails(
        &h,
        &a,
        "sotun__app__apply",
        json!({ "files": notes(), "dry_run": false }),
    )
    .await;
    assert_eq!(p["code"], "app.apply_requires_operator", "{p}");
    assert!(
        p["detail"].as_str().unwrap().contains("operator grant"),
        "{p}"
    );
    assert!(!dir.join("notes").exists());
}

#[tokio::test]
async fn an_operator_installs_evolves_and_is_refused_a_destructive_change() {
    let Some((h, dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aip3").await;
    let a = make_operator(&h, &a).await;
    h.customer(&a, "warm-up").await;

    // install
    let v = ok(
        &h,
        &a,
        "sotun__app__apply",
        json!({ "files": notes(), "dry_run": false }),
    )
    .await;
    assert_eq!(v["applied"], true, "{v}");
    assert_eq!(v["files_changed"], true);
    assert_eq!(
        v["restart_required"], true,
        "the running server has not loaded it"
    );
    assert_eq!(read(&dir, "notes/app.yaml"), NOTES_APP);
    assert!(
        !dir.join(".history/notes").exists(),
        "a first install has no previous version"
    );

    // a repeat is a no-op
    let v = ok(
        &h,
        &a,
        "sotun__app__apply",
        json!({ "files": notes(), "dry_run": false }),
    )
    .await;
    assert_eq!(v["files_changed"], false);
    assert_eq!(v["plan"]["up_to_date"], true);

    // the audit trail has the installs
    let log = ok(
        &h,
        &a,
        "sotun__audit__list",
        json!({ "action": "sotun.app.apply" }),
    )
    .await;
    assert_eq!(log["items"].as_array().unwrap().len(), 2, "{log}");
    assert_eq!(log["items"][0]["target"], "sotun.app:notes");

    // evolve: a new column is safe
    let v2 = notes_with("tags: { type: string, max: 200 }");
    let dry = ok(&h, &a, "sotun__app__apply", json!({ "files": v2 })).await;
    assert_eq!(dry["previous_version"], "0.1.0");
    assert_eq!(
        dry["change"]["models"]["changed"]["note"]["fields_added"],
        json!(["tags"])
    );
    let v = ok(
        &h,
        &a,
        "sotun__app__apply",
        json!({ "files": v2, "dry_run": false }),
    )
    .await;
    assert_eq!(v["applied"], true, "{v}");
    assert!(read(&dir, "notes/app.yaml").contains("tags:"));
    let kept: Vec<_> = std::fs::read_dir(dir.join(".history/notes"))
        .expect("the previous version is kept, never deleted")
        .collect();
    assert_eq!(kept.len(), 1);
    let old = kept[0].as_ref().unwrap().path().join("app.yaml");
    assert_eq!(std::fs::read_to_string(old).unwrap(), NOTES_APP);

    // a restart (a new kernel over the same folder) serves the new tools and the new column
    let mut h2 = Harness::new().await.unwrap();
    h2.cfg.apps_dir = dir.clone();
    rebuild(&mut h2);
    let l = ok(&h2, &a, "sotun__app__list", json!({})).await;
    let notes_app = l["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["app"] == "notes")
        .unwrap();
    assert_eq!(notes_app["version"], "0.2.0");
    assert_eq!(notes_app["restart_required"], false);
    let rec = ok(
        &h2,
        &a,
        "notes__note__create",
        json!({ "fields": { "title": "hello", "tags": "a,b" } }),
    )
    .await;
    assert_eq!(rec["title"], "hello");

    // dropping the column is destructive: refused, nothing written
    let v3 = json!({ "app.yaml": NOTES_APP.replace("0.1.0", "0.3.0") });
    let dry = ok(&h2, &a, "sotun__app__apply", json!({ "files": v3 })).await;
    assert_eq!(dry["plan"]["destructive"], true, "{dry}");
    let before = read(&dir, "notes/app.yaml");
    let p = fails(
        &h2,
        &a,
        "sotun__app__apply",
        json!({ "files": v3, "dry_run": false }),
    )
    .await;
    assert_eq!(p["code"], "app.destructive_change", "{p}");
    assert_eq!(
        read(&dir, "notes/app.yaml"),
        before,
        "a refused apply leaves the files alone"
    );
    // the operator can still do it on purpose
    let v = ok(
        &h2,
        &a,
        "sotun__app__apply",
        json!({ "files": v3, "dry_run": false, "allow_destructive": true }),
    )
    .await;
    assert_eq!(v["applied"], true, "{v}");
    assert!(!read(&dir, "notes/app.yaml").contains("tags:"));
}

#[tokio::test]
async fn an_invalid_bundle_never_reaches_the_disk_even_for_an_operator() {
    let Some((h, dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aip4").await;
    let a = make_operator(&h, &a).await;
    let bad = json!({ "app.yaml": "app: notes\nversion: 0.1.0\nmodels:\n  note:\n    fields:\n      title: { type: strng }\n" });
    let p = fails(
        &h,
        &a,
        "sotun__app__apply",
        json!({ "files": bad, "dry_run": false }),
    )
    .await;
    assert_eq!(p["code"], "validation.failed", "{p}");
    assert!(!dir.join("notes").exists());
    assert!(!dir.join(".staging").exists());
}

#[tokio::test]
async fn a_cross_app_reference_is_checked_against_the_installed_apps() {
    let Some((h, _dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aip5").await;
    let card = |target: &str| {
        json!({ "app.yaml": format!("app: loyalty
version: 0.1.0
title: {{ en: Loyalty }}
depends_on: [shop]
models:
  card:
    title: {{ en: Card }}
    fields:
      holder: {{ type: ref, to: {target} }}
") })
    };
    let v = ok(
        &h,
        &a,
        "sotun__app__draft",
        json!({ "files": card("shop.customer") }),
    )
    .await;
    assert_eq!(v["app"], "loyalty", "{v}");
    let p = fails(
        &h,
        &a,
        "sotun__app__draft",
        json!({ "files": card("shop.ghost") }),
    )
    .await;
    assert_eq!(p["code"], "validation.failed", "{p}");
    assert!(p["errors"].to_string().contains("ghost"), "{p}");
}

// ---------------------------------------------------------------- review additions

#[tokio::test]
async fn draft_checks_policies_the_way_the_server_will_load_them() {
    let Some((h, _dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aid6").await;
    // a rule with no roles passes YAML but would stop the server from booting after an apply
    let bad = json!({ "app.yaml": NOTES_APP, "policies.yaml": "permit:
  - roles: []
    capabilities: [\"notes.note.list\"]
" });
    let p = fails(&h, &a, "sotun__app__draft", json!({ "files": bad })).await;
    assert_eq!(p["code"], "validation.failed", "{p}");
    assert!(
        error_paths(&p)
            .iter()
            .any(|x| x.contains("policies.yaml") && x.ends_with("/roles")),
        "{p}"
    );
    // an unknown key in a rule is refused as well
    let bad = json!({ "app.yaml": NOTES_APP, "policies.yaml": "permit:
  - roles: [member]
    capabilites: [\"notes.note.list\"]
" });
    let p = fails(&h, &a, "sotun__app__draft", json!({ "files": bad })).await;
    assert_eq!(p["code"], "validation.failed", "{p}");
}

#[tokio::test]
async fn policies_that_reach_beyond_the_app_are_refused() {
    // D-SEC-20: the boot loader refuses these (policy.foreign_capability); authoring must too,
    // or an apply would grant `*` instance-wide and stop the next start.
    let Some((h, dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aid7").await;
    let own = json!({ "app.yaml": NOTES_APP, "policies.yaml": "permit:
  - roles: [member]
    capabilities: [\"notes.note.list\"]
" });
    let v = ok(&h, &a, "sotun__app__draft", json!({ "files": own })).await;
    assert_eq!(v["warnings"], json!([]), "{v}");
    let op = make_operator(&h, &a).await;
    for caps in [
        "\"*\", \"notes.note.list\"",
        "\"sotun.tenant.*\"",
        "\"shop.*\"",
    ] {
        let wide = json!({ "app.yaml": NOTES_APP, "policies.yaml": format!("permit:
  - roles: [member]
    capabilities: [{caps}]
") });
        let p = fails(
            &h,
            &a,
            "sotun__app__draft",
            json!({ "files": wide.clone() }),
        )
        .await;
        assert_eq!(p["code"], "validation.failed", "{p}");
        assert!(
            p["errors"]
                .to_string()
                .contains("policy.foreign_capability"),
            "{p}"
        );
        assert!(
            error_paths(&p)
                .iter()
                .any(|x| x.ends_with("policies.yaml/permit/0/capabilities")),
            "{p}"
        );
        // the dry run and a real apply by an operator are refused the same way
        let d = fails(
            &h,
            &a,
            "sotun__app__apply",
            json!({ "files": wide.clone() }),
        )
        .await;
        assert_eq!(d["code"], "validation.failed", "{d}");
        let r = fails(
            &h,
            &op,
            "sotun__app__apply",
            json!({ "files": wide, "dry_run": false }),
        )
        .await;
        assert_eq!(r["code"], "validation.failed", "{r}");
        assert!(!dir.join("notes").exists(), "nothing was written");
    }
    // what was installed still boots
    build_kernel(&h.cfg, &h.pool).expect("the apps folder still loads");
}

#[tokio::test]
async fn an_operators_api_token_cannot_install_an_app() {
    // SEC-2 on the authoring path: operator power comes only with a session, so a leaked API
    // token of an operator cannot change the whole instance.
    let Some((h, dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aio2").await;
    let session = make_operator(&h, &a).await;
    let p = fails(
        &h,
        &a,
        "sotun__app__apply",
        json!({ "files": notes(), "dry_run": false }),
    )
    .await;
    assert_eq!(p["code"], "app.apply_requires_operator", "{p}");
    assert!(!dir.join("notes").exists(), "nothing was written");
    let v = ok(
        &h,
        &session,
        "sotun__app__apply",
        json!({ "files": notes(), "dry_run": false }),
    )
    .await;
    assert_eq!(v["applied"], true, "{v}");
}

#[tokio::test]
async fn a_real_apply_without_an_owner_credential_writes_nothing() {
    // D-SEC-21: `sotun serve` holds no owner credential; the apply (dry run included, the plan
    // runs as the owner role) must say so before the folder is touched, not fail with a 500.
    let Some((mut h, dir)) = harness_in_copy().await else {
        return;
    };
    h.cfg.owner_database_url = String::new();
    rebuild(&mut h);
    let a = h.actor("aio1").await;
    let a = make_operator(&h, &a).await;
    let d = fails(&h, &a, "sotun__app__apply", json!({ "files": notes() })).await;
    assert_eq!(d["code"], "app.apply_needs_owner", "{d}");
    assert_eq!(d["status"], 503, "{d}");
    // a draft needs no database and still works
    ok(&h, &a, "sotun__app__draft", json!({ "files": notes() })).await;
    let p = fails(
        &h,
        &a,
        "sotun__app__apply",
        json!({ "files": notes(), "dry_run": false }),
    )
    .await;
    assert_eq!(p["code"], "app.apply_needs_owner", "{p}");
    assert!(!dir.join("notes").exists(), "nothing was written");
    assert!(!dir.join(".history").exists(), "no swap happened");
}

#[tokio::test]
async fn the_same_definition_twice_is_refused() {
    let Some((h, _dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aid8").await;
    let two = json!({
        "app.yaml": "app: notes
version: 0.1.0
title: { en: Notes }
",
        "models/note.yaml": "title: { en: Note }
fields:
  title: { type: string }
",
        "models/note.yml": "title: { en: Note }
fields:
  body: { type: text }
",
    });
    let p = fails(&h, &a, "sotun__app__draft", json!({ "files": two })).await;
    assert_eq!(p["code"], "validation.failed", "{p}");
    assert!(
        p["errors"]
            .to_string()
            .contains("definition.duplicate_file"),
        "{p}"
    );
}

#[tokio::test]
async fn allow_destructive_does_not_cover_other_apps() {
    let Some((h, dir)) = harness_in_copy().await else {
        return;
    };
    let a = h.actor("aip6").await;
    let a = make_operator(&h, &a).await;
    h.customer(&a, "warm-up").await;
    ok(
        &h,
        &a,
        "sotun__app__apply",
        json!({ "files": notes(), "dry_run": false }),
    )
    .await;
    // the notes folder disappears from disk (moved aside, never deleted); a restart no longer serves it
    let aside = std::env::temp_dir().join(format!("sotun-aiapp-aside-{}", uniq()));
    std::fs::rename(dir.join("notes"), &aside).unwrap();
    let mut h2 = Harness::new().await.unwrap();
    h2.cfg.apps_dir = dir.to_path_buf();
    rebuild(&mut h2);
    let memos = json!({ "app.yaml": NOTES_APP.replace("app: notes", "app: memos") });
    let dry = ok(&h2, &a, "sotun__app__apply", json!({ "files": memos })).await;
    assert_eq!(dry["plan"]["destructive"], false, "{dry}");
    assert_eq!(dry["plan"]["destructive_other_apps"], true, "{dry}");
    let p = fails(
        &h2,
        &a,
        "sotun__app__apply",
        json!({ "files": memos, "dry_run": false, "allow_destructive": true }),
    )
    .await;
    assert_eq!(p["code"], "app.destructive_other_app", "{p}");
    assert!(!dir.join("memos").exists(), "nothing was written");
    // without the flag the other app's drop is skipped and the new app installs
    let v = ok(
        &h2,
        &a,
        "sotun__app__apply",
        json!({ "files": memos, "dry_run": false }),
    )
    .await;
    assert_eq!(v["applied"], true, "{v}");
    let _ = std::fs::remove_dir_all(&aside);
}
