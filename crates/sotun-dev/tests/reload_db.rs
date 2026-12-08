//! The whole reload path against a real Postgres: files on disk -> `Reloader` -> `DevApplier`
//! (kernel rebuild, tenant migration, router swap) -> HTTP through the swapped router.
//!
//! Skips with a message when `SOTUN_TEST_DATABASE_URL` / `SOTUN_TEST_OWNER_DATABASE_URL` are not
//! set (run `tools/test_db.sh cargo test --workspace -j 4`).

use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use sotun_core::{Config, RunEnv};
use sotun_dev::hub::DevEvent;
use sotun_dev::reload::Reloader;
use sotun_dev::runtime::DevApplier;
use sotun_dev::swap::Swap;
use sotun_server::Limits;
use tower::ServiceExt;
use uuid::Uuid;

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("sotun-dev-it-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
    fn write(&self, rel: &str, body: &str) {
        let f = self.0.join(rel);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, body).unwrap();
    }
    fn remove(&self, rel: &str) {
        let _ = std::fs::remove_file(self.0.join(rel));
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"));
    let body = match body {
        Some(b) => {
            req = req.header("content-type", "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn app_yaml() -> &'static str {
    "app: crm\nversion: 0.1.0\ntitle: CRM\n"
}

fn item(fields: &str) -> String {
    format!(
        "title: Item\ntitle_plural: Items\ndisplay: name\nfields:\n  name: {{ type: string }}\n{fields}"
    )
}

const THING: &str =
    "title: Thing\ntitle_plural: Things\ndisplay: label\nfields:\n  label: { type: string }\n";

#[tokio::test]
async fn saving_definitions_changes_the_running_server_and_a_broken_save_changes_nothing() {
    let (Ok(url), Ok(owner_url)) = (
        std::env::var("SOTUN_TEST_DATABASE_URL"),
        std::env::var("SOTUN_TEST_OWNER_DATABASE_URL"),
    ) else {
        let msg = "SOTUN_TEST_DATABASE_URL / SOTUN_TEST_OWNER_DATABASE_URL are not set (run `tools/test_db.sh cargo test --workspace -j 4`)";
        // fail instead of skipping when the run asked for the database (TES-1)
        let required = std::env::var("SOTUN_REQUIRE_DB").is_ok_and(|v| v == "1")
            || std::env::var_os("CI").is_some();
        assert!(
            !required,
            "database required (SOTUN_REQUIRE_DB=1 or CI) but {msg}"
        );
        eprintln!("SKIPPED reload_db: {msg}");
        return;
    };
    let owner = sotun_db::connect(&owner_url, 2).await.expect("owner pool");
    sotun_db::migrate(&owner)
        .await
        .expect("platform migrations");
    let pool = sotun_db::connect(&url, 8).await.expect("app pool");

    // A throwaway user and workspace, so repeated runs never collide.
    let n = Uuid::new_v4().simple().to_string();
    let user = sotun_auth::service::signup(
        &pool,
        &format!("devit-{}@example.com", &n[..12]),
        "Correct-Horse-9-battery",
        "devit",
    )
    .await
    .expect("signup");
    let slug = format!("devit-{}", &n[..10]);
    let tenant = sotun_tenancy::service::create_tenant(&pool, user.id, &slug, "devit", 0)
        .await
        .expect("tenant");
    let (_, token) =
        sotun_auth::service::create_api_token(&pool, user.id, "it", Some(tenant.id), Some(1))
            .await
            .expect("token");

    let cfg = Config {
        database_url: url.clone(),
        owner_database_url: owner_url.clone(),
        bind: "127.0.0.1:0".parse().unwrap(),
        data_dir: std::env::temp_dir().join("sotun-dev-it-data"),
        apps_dir: PathBuf::from("./apps"),
        env: RunEnv::Dev,
        public_url: "http://localhost".into(),
        trust_proxy: false,
        max_tenants_per_user: 0,
    };
    let dir = Dir::new();
    dir.write("crm/app.yaml", app_yaml());
    dir.write("crm/models/item.yaml", &item(""));

    let swap = Swap::new(Router::new());
    let applier = DevApplier::new(
        cfg,
        pool.clone(),
        tenant.id,
        Limits::from_env(),
        dir.path().join("no-web-build"),
        swap.clone(),
    );
    let mut reloader = Reloader::new(dir.path().to_path_buf(), applier);
    let live = swap.router();
    let base = format!("/api/v1/t/{slug}");

    // 1. first load: the model is served and its table exists
    assert!(matches!(
        reloader.reload().await,
        DevEvent::Reloaded { seq: 1, .. }
    ));
    let (s, v) = send(
        &live,
        "POST",
        &format!("{base}/crm/item"),
        &token,
        Some(json!({ "name": "first" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let (s, _) = send(&live, "GET", &format!("{base}/crm/thing"), &token, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "no `thing` model yet");

    // 2. save: a new field and a new model appear without restarting anything
    dir.write("crm/models/item.yaml", &item("  note: { type: string }\n"));
    dir.write("crm/models/thing.yaml", THING);
    match reloader.reload().await {
        DevEvent::Reloaded {
            seq,
            changes,
            warnings,
        } => {
            assert_eq!(seq, 2);
            assert!(
                changes
                    .iter()
                    .any(|c| c.section == "models" && c.key == "thing"),
                "{changes:?}"
            );
            assert!(warnings.is_empty(), "{warnings:?}");
        }
        other => panic!("expected a reload, got {other:?}"),
    }
    let (s, v) = send(
        &live,
        "POST",
        &format!("{base}/crm/item"),
        &token,
        Some(json!({ "name": "second", "note": "hello" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "new field is writable: {v}");
    let (s, v) = send(
        &live,
        "POST",
        &format!("{base}/crm/thing"),
        &token,
        Some(json!({ "label": "t" })),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::CREATED,
        "new model is served and migrated: {v}"
    );

    // 3. broken save: every problem is reported and the previous definitions keep serving
    dir.write("crm/models/thing.yaml", "title: Thing\ntitle_plural: Things\ndisplay: label\nfields:\n  label: { type: nonsense }\n");
    match reloader.reload().await {
        DevEvent::Failed { seq, error } => {
            assert_eq!(seq, 3);
            assert!(
                !error.errors.is_empty() || error.detail.is_some(),
                "{error:?}"
            );
        }
        other => panic!("expected a failure, got {other:?}"),
    }
    let (s, v) = send(
        &live,
        "POST",
        &format!("{base}/crm/thing"),
        &token,
        Some(json!({ "label": "still" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "old definitions still serve: {v}");

    // 4. reverting the broken save is "unchanged": nothing to apply
    dir.write("crm/models/thing.yaml", THING);
    assert!(matches!(
        reloader.reload().await,
        DevEvent::Unchanged { seq: 4 }
    ));

    // 5. removing the field is destructive: it is reported, not executed
    dir.write("crm/models/item.yaml", &item(""));
    match reloader.reload().await {
        DevEvent::Reloaded { warnings, .. } => {
            assert!(
                warnings.iter().any(|w| w.contains("--allow-destructive")),
                "{warnings:?}"
            );
        }
        other => panic!("expected a reload, got {other:?}"),
    }
    let (s, v) = send(&live, "GET", &format!("{base}/crm/item"), &token, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(
        v["items"].as_array().is_some_and(|a| a.len() == 2),
        "rows survive: {v}"
    );

    // 6. deleting the model file removes its routes
    dir.remove("crm/models/thing.yaml");
    assert!(matches!(reloader.reload().await, DevEvent::Reloaded { .. }));
    let (s, _) = send(&live, "GET", &format!("{base}/crm/thing"), &token, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}
