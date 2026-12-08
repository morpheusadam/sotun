//! Shared harness for the database-backed tests. They run in-process (`router(AppState)` driven
//! with `tower::ServiceExt::oneshot`, no socket) against the dev Postgres and skip with a clear
//! message when `SOTUN_TEST_DATABASE_URL` is not set. Run them with
//! `tools/test_db.sh cargo test --workspace -j 4`.
#![allow(dead_code)]
use std::path::PathBuf;
use std::sync::Once;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use serde_json::{Value, json};
use sotun_core::{Config, RunEnv};
use sotun_server::{AppState, build_kernel, router};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

pub const PASSWORD: &str = "Correct-Horse-9-battery";

pub fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../sotun-model/tests/fixtures/apps")
}

/// Apps with WASM plugins (M8), kept apart from the shop so only `plugins.rs` loads them.
pub fn plugapps() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugapps")
}

/// Print why a database test did not run; panic instead when the database was required.
pub fn skip(test: &str) {
    let msg = "SOTUN_TEST_DATABASE_URL / SOTUN_TEST_OWNER_DATABASE_URL are not set (run `tools/test_db.sh cargo test --workspace -j 4`)";
    assert!(
        !db_required(),
        "{test}: database required (SOTUN_REQUIRE_DB=1 or CI) but {msg}"
    );
    eprintln!("SKIPPED {test}: {msg}");
}

/// A DB test that cannot reach its database fails instead of skipping when the run asked for the
/// database (`SOTUN_REQUIRE_DB=1`, set by `tools/test_db.sh`) or runs in CI (TES-1).
fn db_required() -> bool {
    std::env::var("SOTUN_REQUIRE_DB").is_ok_and(|v| v == "1") || std::env::var_os("CI").is_some()
}

/// `let Some(h) = harness!() else { return };`
#[macro_export]
macro_rules! harness {
    () => {{
        let h = $crate::common::Harness::new().await;
        if h.is_none() {
            $crate::common::skip(module_path!());
        }
        h
    }};
}

static MIGRATE: Once = Once::new();

/// The platform tables are migrated once per test process, on a private runtime (each test has its
/// own runtime, so a pool cannot be shared between them).
fn migrate_once(owner_url: &str) {
    let url = owner_url.to_string();
    MIGRATE.call_once(move || {
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let pool = sotun_db::connect(&url, 2).await.expect("connect owner");
                sotun_db::migrate(&pool).await.expect("platform migrations");
            });
        })
        .join()
        .expect("migration thread");
    });
}

pub struct Harness {
    pub state: AppState,
    pub app: Router,
    pub pool: PgPool,
    pub owner: PgPool,
    pub cfg: Config,
}

/// One user with one workspace and a bearer token for it.
#[derive(Clone, Debug)]
pub struct Actor {
    pub user_id: Uuid,
    pub tenant_id: Uuid,
    pub slug: String,
    pub token: String,
    pub email: String,
}

impl Harness {
    pub async fn new() -> Option<Self> {
        Self::with_apps(fixtures()).await
    }

    /// The harness over another apps directory.
    pub async fn with_apps(apps_dir: PathBuf) -> Option<Self> {
        let url = std::env::var("SOTUN_TEST_DATABASE_URL").ok()?;
        let owner_url = std::env::var("SOTUN_TEST_OWNER_DATABASE_URL").ok()?;
        migrate_once(&owner_url);
        let cfg = Config {
            database_url: url.clone(),
            owner_database_url: owner_url.clone(),
            bind: "127.0.0.1:0".parse().unwrap(),
            data_dir: std::env::temp_dir().join("sotun-test-data"),
            apps_dir,
            env: RunEnv::Dev,
            public_url: "http://localhost".into(),
            trust_proxy: false,
            max_tenants_per_user: 0,
        };
        let pool = sotun_db::connect(&url, 8).await.expect("connect app role");
        let owner = sotun_db::connect(&owner_url, 4)
            .await
            .expect("connect owner role");
        let kernel = build_kernel(&cfg, &pool).expect("kernel");
        let mcp = sotun_mcp::McpServer::new(kernel.clone());
        let state = AppState {
            pool: pool.clone(),
            cfg: cfg.clone(),
            kernel,
            mcp,
        };
        let app = router(state.clone());
        Some(Self {
            state,
            app,
            pool,
            owner,
            cfg,
        })
    }

    /// A fresh user and workspace (the user is its owner), with a bearer token scoped to it.
    pub async fn actor(&self, tag: &str) -> Actor {
        let n = Uuid::new_v4().simple().to_string();
        let email = format!("{tag}-{}@example.com", &n[..12]);
        let user = sotun_auth::service::signup(&self.pool, &email, PASSWORD, tag)
            .await
            .expect("signup");
        let slug = format!("{tag}-{}", &n[..10]);
        let tenant = sotun_tenancy::service::create_tenant(&self.pool, user.id, &slug, tag, 0)
            .await
            .expect("create tenant");
        let (_, token) = sotun_auth::service::create_api_token(
            &self.pool,
            user.id,
            "test",
            Some(tenant.id),
            Some(1),
        )
        .await
        .expect("token");
        Actor {
            user_id: user.id,
            tenant_id: tenant.id,
            slug,
            token,
            email,
        }
    }

    /// A second user who joins `owner`'s workspace with `roles` (through a real invite).
    pub async fn member(&self, owner: &Actor, tag: &str, roles: &[&str]) -> Actor {
        let n = Uuid::new_v4().simple().to_string();
        let email = format!("{tag}-{}@example.com", &n[..12]);
        let user = sotun_auth::service::signup(&self.pool, &email, PASSWORD, tag)
            .await
            .expect("signup");
        let inviter = sotun_types::Principal {
            user_id: Some(owner.user_id),
            tenant_id: Some(owner.tenant_id),
            roles: vec!["owner".into()],
            operator: false,
            ..Default::default()
        };
        let (_, clear) = sotun_tenancy::service::invite(
            &self.pool,
            &inviter,
            &email,
            roles.iter().map(|r| r.to_string()).collect(),
        )
        .await
        .expect("invite");
        sotun_tenancy::service::accept_invite(&self.pool, user.id, &clear)
            .await
            .expect("accept");
        let (_, token) = sotun_auth::service::create_api_token(
            &self.pool,
            user.id,
            "test",
            Some(owner.tenant_id),
            Some(1),
        )
        .await
        .expect("token");
        Actor {
            user_id: user.id,
            tenant_id: owner.tenant_id,
            slug: owner.slug.clone(),
            token,
            email,
        }
    }

    /// One JSON-RPC message to `/mcp/<slug>`; `None` for an empty (202) answer.
    pub async fn mcp(&self, slug: &str, token: &str, msg: Value) -> (StatusCode, Option<Value>) {
        let (s, _, v) = self
            .send(
                Method::POST,
                &format!("/mcp/{slug}"),
                Some(token),
                &[("accept", "application/json, text/event-stream")],
                Some(msg),
            )
            .await;
        (s, if v.is_null() { None } else { Some(v) })
    }

    /// A raw body (for malformed JSON): returns the parsed JSON answer.
    pub async fn send_raw(&self, path: &str, token: &str, body: &str) -> Value {
        let req = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = self.app.clone().oneshot(req).await.expect("infallible");
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    }

    /// Send one request; returns status, headers and the JSON body (`Null` when empty).
    pub async fn send(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> (StatusCode, HeaderMap, Value) {
        let mut b = Request::builder().method(method).uri(path);
        if let Some(t) = token {
            b = b.header("authorization", format!("Bearer {t}"));
        }
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let req = match body {
            Some(v) => b
                .header("content-type", "application/json")
                .body(Body::from(v.to_string())),
            None => b.body(Body::empty()),
        }
        .unwrap();
        let resp = self.app.clone().oneshot(req).await.expect("infallible");
        let (parts, body) = resp.into_parts();
        let bytes = axum::body::to_bytes(body, 8 * 1024 * 1024).await.unwrap();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (parts.status, parts.headers, json)
    }

    pub async fn get(&self, a: &Actor, path: &str) -> (StatusCode, Value) {
        let (s, _, v) = self
            .send(Method::GET, path, Some(&a.token), &[], None)
            .await;
        (s, v)
    }

    /// `/api/v1/t/<slug>/<rest>` for `a`.
    pub fn url(a: &Actor, rest: &str) -> String {
        format!("/api/v1/t/{}/{rest}", a.slug)
    }

    pub async fn create(&self, a: &Actor, model: &str, fields: Value) -> (StatusCode, Value) {
        let (s, _, v) = self
            .send(
                Method::POST,
                &Self::url(a, &format!("shop/{model}")),
                Some(&a.token),
                &[],
                Some(fields),
            )
            .await;
        (s, v)
    }

    pub async fn create_ok(&self, a: &Actor, model: &str, fields: Value) -> Value {
        let (s, v) = self.create(a, model, fields).await;
        assert_eq!(s, StatusCode::CREATED, "create {model} failed: {v}");
        v
    }

    pub async fn patch(
        &self,
        a: &Actor,
        model: &str,
        id: &str,
        version: i64,
        fields: Value,
    ) -> (StatusCode, Value) {
        let (s, _, v) = self
            .send(
                Method::PATCH,
                &Self::url(a, &format!("shop/{model}/{id}")),
                Some(&a.token),
                &[("if-match", &format!("\"{version}\""))],
                Some(fields),
            )
            .await;
        (s, v)
    }

    pub async fn call(&self, a: &Actor, cap: &str, input: Value) -> (StatusCode, Value) {
        let (s, _, v) = self
            .send(
                Method::POST,
                &Self::url(a, &format!("cap/{cap}")),
                Some(&a.token),
                &[],
                Some(input),
            )
            .await;
        (s, v)
    }

    /// A customer with a unique email, ready to hang orders on.
    pub async fn customer(&self, a: &Actor, name: &str) -> Value {
        let n = Uuid::new_v4().simple().to_string();
        self.create_ok(a, "customer", json!({ "name": name, "email": format!("{name}-{}@example.com", &n[..8]).to_lowercase() })).await
    }
}

/// A short unique suffix for unique fields.
pub fn uniq() -> String {
    Uuid::new_v4().simple().to_string()[..10].to_string()
}
