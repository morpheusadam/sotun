//! # sotun-server
//!
//! Assembles everything behind the HTTP door:
//! - [`AppState`] `{ pool, cfg, kernel }` with `FromRef` for `PgPool`, `Config`, `Kernel`
//!   (platform routers are generic over any state that provides those).
//! - [`build_kernel`]: platform [`SystemPlugin`] + one `sotun_engine::AppPlugin` per folder in
//!   `SOTUN_APPS_DIR` + the merged YAML `PolicySet` as authorizer.
//! - [`router`]: `/healthz`, `/api/v1/auth/*`, tenancy, notifications, SSE, capability calls,
//!   and the built web app (`web/dist`) as fallback when present.
//! - [`serve`]: bind, run with graceful shutdown on Ctrl-C / SIGTERM.
//!
//! Capability calls over HTTP:
//! - `GET  /api/v1/capabilities`                 descriptors exposed on the HTTP door
//! - `POST /api/v1/cap/{id}`                     global capability (body = input JSON)
//! - `POST /api/v1/t/{slug}/cap/{id}`            tenant capability, principal from `TenantCtx`
//!   Header `Idempotency-Key` is passed to the handler (`ctx.idempotency_key`).
//! - `GET  /api/openapi.json`                    OpenAPI 3.1 generated from the registry ([`openapi`])
//! - `POST /mcp`, `POST /mcp/{slug}`             MCP over Streamable HTTP ([`mcp_http`])

use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::extract::{FromRef, Path as UrlPath, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use serde_json::{Value, json};
use sotun_auth::MaybeUser;
use sotun_authz::PolicySet;
use sotun_core::{ApiResult, Config, Json, RunEnv};
use sotun_kernel::{CapabilityDescriptor, Ctx, Kernel, Manifest, Plugin, Registrar, handler};
use sotun_store::{PgStore, StoreHandle};
use sotun_types::{Door, Error, FieldError, Principal, Result};
use sqlx::PgPool;

pub mod authoring;
pub mod host;
mod jobs_caps;
pub mod mcp_http;
mod members;
pub mod meta;
mod notify_caps;
pub mod oauth;
pub mod openapi;
pub mod rest;
pub mod sync;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub cfg: Config,
    pub kernel: Kernel,
    pub mcp: sotun_mcp::McpServer,
}

impl FromRef<AppState> for PgPool {
    fn from_ref(s: &AppState) -> Self {
        s.pool.clone()
    }
}
impl FromRef<AppState> for Config {
    fn from_ref(s: &AppState) -> Self {
        s.cfg.clone()
    }
}
impl FromRef<AppState> for sotun_mcp::McpServer {
    fn from_ref(s: &AppState) -> Self {
        s.mcp.clone()
    }
}
impl FromRef<AppState> for Kernel {
    fn from_ref(s: &AppState) -> Self {
        s.kernel.clone()
    }
}

/// Platform capabilities (owner `sotun`).
pub struct SystemPlugin;

impl Plugin for SystemPlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "sotun".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            title: "Sotun platform".into(),
            depends_on: vec![],
        }
    }
    fn build(&self, r: &mut Registrar) -> Result<()> {
        authoring::register(r);
        members::register(r);
        notify_caps::register(r);
        jobs_caps::register(r);
        r.capability(
            CapabilityDescriptor::query("sotun.system.ping", "Health check through the kernel", json!({ "type": "object" }))
                .describe("Returns `pong`, the server version and who you are. Safe for anyone.")
                .global(),
            handler(|ctx: Ctx, _input: Value| async move {
                Ok(json!({ "pong": true, "version": env!("CARGO_PKG_VERSION"), "door": ctx.door, "user_id": ctx.principal.user_id, "tenant_id": ctx.principal.tenant_id }))
            }),
        );
        r.capability(
            CapabilityDescriptor::query(
                "sotun.me.whoami",
                "The calling principal",
                json!({ "type": "object" }),
            )
            .describe("User id, active tenant and roles of the caller.")
            .global(),
            handler(|ctx: Ctx, _input: Value| async move {
                Ok(serde_json::to_value(&ctx.principal).unwrap_or(Value::Null))
            }),
        );
        let mut audit = CapabilityDescriptor::query(
            "sotun.audit.list",
            "Read the workspace audit log",
            json!({
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50 },
                    "before_id": { "type": "integer", "description": "Page cursor: the `next_before_id` of the previous page." },
                    "action": { "type": "string", "description": "Exact action, e.g. `crm.lead.update`." },
                    "target": { "type": "string", "description": "Exact target, e.g. `crm.lead:<id>`." },
                    "user_id": { "type": "string", "format": "uuid" }
                },
                "additionalProperties": false
            }),
        )
        .describe(
            "Who changed what and when, newest first: action, target (`crm.lead:<id>`), door, user, request id and the names of the changed fields; models with `audit_values: true` also give `data.changes` = `{field: [old, new]}`. Workspace admins only.",
        );
        audit.tier = sotun_kernel::Tier::Admin;
        r.capability(
            audit,
            handler(|ctx: Ctx, input: Value| async move {
                let pool = ctx.resource::<PgPool>()?;
                audit_list(&pool, &ctx.principal, &input).await
            }),
        );
        sotun_engine::register_sync(r);
        Ok(())
    }
}

/// One page of `sotun.audit_log` for the principal's workspace (RLS `audit_read` does the scoping).
async fn audit_list(pool: &PgPool, p: &Principal, input: &Value) -> Result<Value> {
    let limit = input
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(50)
        .clamp(1, 200);
    let before = input.get("before_id").and_then(Value::as_i64);
    let text = |k: &str| input.get(k).and_then(Value::as_str).map(str::to_string);
    let user: Option<uuid::Uuid> = match input.get("user_id").and_then(Value::as_str) {
        Some(s) => Some(uuid::Uuid::try_parse(s).map_err(|_| {
            sotun_types::Error::validation(vec![sotun_types::FieldError::new(
                "/user_id",
                "validation.bad_uuid",
                "expected a uuid",
            )])
        })?),
        None => None,
    };
    type Row = (
        i64,
        Option<uuid::Uuid>,
        String,
        String,
        Option<String>,
        Value,
        Option<String>,
        String,
    );
    let mut tx = sotun_db::begin(pool, p).await?;
    let rows: Vec<Row> = sqlx::query_as(
        "select id, user_id, door, action, target, data, request_id,
                to_char(at at time zone 'utc', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')
         from sotun.audit_log
         where tenant_id = sotun.tid()
           and ($1::bigint is null or id < $1)
           and ($2::text is null or action = $2)
           and ($3::text is null or target = $3)
           and ($4::uuid is null or user_id = $4)
         order by id desc limit $5",
    )
    .bind(before)
    .bind(text("action"))
    .bind(text("target"))
    .bind(user)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    let next = if rows.len() as i64 == limit {
        rows.last().map(|r| r.0)
    } else {
        None
    };
    let items: Vec<Value> = rows
        .into_iter()
        .map(
            |(id, user_id, door, action, target, data, request_id, at)| {
                json!({ "id": id, "at": at, "user_id": user_id, "door": door, "action": action,
                    "target": target, "data": data, "request_id": request_id })
            },
        )
        .collect();
    Ok(json!({ "items": items, "next_before_id": next }))
}

/// Load every `apps/<app>/` folder (skips folders without `app.yaml`) and its `policies.yaml`.
pub fn load_apps(apps_dir: &Path) -> Result<(Vec<sotun_model::AppDef>, PolicySet)> {
    let Ok(rd) = std::fs::read_dir(apps_dir) else {
        return Ok((vec![], PolicySet::platform_defaults()));
    };
    let mut dirs: Vec<_> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("app.yaml").is_file())
        .collect();
    dirs.sort();
    load_app_dirs(&dirs)
}

/// Load, validate and cross-check the given app folders, in the order given (`sotun dev` uses this
/// for a single app folder as well as for a folder of apps).
pub fn load_app_dirs(dirs: &[std::path::PathBuf]) -> Result<(Vec<sotun_model::AppDef>, PolicySet)> {
    let mut apps = vec![];
    let mut policies = PolicySet::platform_defaults();
    for d in dirs {
        let app = sotun_model::load_app(d)?;
        sotun_model::validate_app(&app, &d.display().to_string())?;
        let pf = d.join("policies.yaml");
        if let Ok(src) = std::fs::read_to_string(&pf) {
            let file = pf.display().to_string();
            let set = PolicySet::from_yaml(&src, &file)?;
            lint_app_policies(&app.app, &set, &file)?;
            policies = policies.merge(set);
        }
        apps.push(app);
    }
    sotun_model::validate_apps(&apps)?;
    Ok((apps, policies))
}

/// An app's policy file may only name its own capabilities (`<app>.*`). A rule such as
/// `capabilities: ["*"]` or `["sotun.*"]` would otherwise let an installed app grant platform
/// or other apps' capabilities to its roles (the rules are merged into one global set).
pub(crate) fn lint_app_policies(app: &str, set: &PolicySet, file: &str) -> Result<()> {
    let mut errs = vec![];
    for (kind, rules) in [("permit", &set.permit), ("forbid", &set.forbid)] {
        for (i, r) in rules.iter().enumerate() {
            for pat in &r.capabilities {
                // The one platform capability an app may grant: attaching a photo to its own records
                // (non-admins stay limited to small images and a quota, see sotun-files `member_guard`).
                if pat != "files.file.upload" && pat.split('.').next() != Some(app) {
                    errs.push(
                        FieldError::new(
                            format!("{file}/{kind}/{i}/capabilities"),
                            "policy.foreign_capability",
                            format!("`{pat}` is not a capability of the `{app}` app"),
                        )
                        .hint(format!(
                            "policies of app `{app}` may only name `{app}.*` capabilities; platform rules live in the platform defaults"
                        )),
                    );
                }
            }
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(Error::validation(errs))
    }
}
pub fn build_kernel(cfg: &Config, pool: &PgPool) -> Result<Kernel> {
    let (apps, policies) = load_apps(&cfg.apps_dir)?;
    build_kernel_from(cfg, pool, apps, policies)
}

/// [`build_kernel`] for definitions that are already loaded and validated (`sotun dev` rebuilds
/// the kernel from them on every reload).
pub fn build_kernel_from(
    cfg: &Config,
    pool: &PgPool,
    apps: Vec<sotun_model::AppDef>,
    policies: PolicySet,
) -> Result<Kernel> {
    let store = PgStore::new(
        pool.clone(),
        cfg.owner_url().map(String::from),
        apps.clone(),
    );
    let files = Arc::new(sotun_files::FileService::from_config(
        sotun_files::FilesConfig::from_env(&cfg.data_dir)?,
    )?);
    let mut b = Kernel::builder()
        .plugin(SystemPlugin)
        .plugin(sotun_files::FilesPlugin {
            service: files.clone(),
        })
        .resource_arc(files)
        .resource(pool.clone())
        .resource(cfg.clone())
        .resource(StoreHandle(Arc::new(store)))
        .resource(policies.clone())
        .authorizer(policies)
        .resource(sotun_mcp::AppCatalog(apps.clone()));
    if apps.iter().any(|a| !a.plugins.is_empty()) {
        b = b.resource(sotun_engine::PluginHost::new(&apps, wasm_backend()?)?);
    }
    for app in apps {
        b = b.plugin(sotun_engine::AppPlugin::new(app));
    }
    b.build()
}

/// Compile every plugin module of `apps` (the checks `serve` does at start-up) without a database.
/// `sotun validate` calls it so a broken module is reported as `plugin.module_invalid` with its path.
pub fn check_plugins(apps: &[sotun_model::AppDef]) -> Result<()> {
    if apps.iter().any(|a| !a.plugins.is_empty()) {
        sotun_engine::PluginHost::new(apps, wasm_backend()?)?;
    }
    Ok(())
}

/// `SOTUN_WASM_BACKEND`: `interpreter` (default, runs under systemd `MemoryDenyWriteExecute`) or
/// `native` (Cranelift JIT, faster, needs writable+executable memory). Anything else is refused.
fn wasm_backend() -> Result<sotun_wasm::Backend> {
    match std::env::var("SOTUN_WASM_BACKEND") {
        Ok(v) if !v.trim().is_empty() => v.trim().parse().map_err(|_| {
            sotun_types::Error::new(500, "plugin.bad_backend").detail(format!(
                "SOTUN_WASM_BACKEND=`{v}` is not `interpreter` or `native`"
            ))
        }),
        _ => Ok(sotun_wasm::Backend::Interpreter),
    }
}

/// Runtime limits of the HTTP door, read from the environment (documented in `.env.example` and
/// `docs/deployment.md`). Invalid or zero values fall back to the default.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Tenant capabilities that may take a body up to `large_body_limit_bytes` (a restore). Set by
    /// the app, not the environment.
    pub large_body_capabilities: &'static [&'static str],
    /// `SOTUN_LARGE_BODY_LIMIT_BYTES`: the limit for those capabilities (default 64 MiB).
    pub large_body_limit_bytes: usize,
    /// `SOTUN_DB_POOL_MAX`: maximum connections of the runtime pool (default 20).
    pub db_pool_max: u32,
    /// `SOTUN_REQUEST_TIMEOUT_SECS`: time to produce a response (default 60); streams (SSE) are not cut.
    pub request_timeout_secs: u64,
    /// `SOTUN_BODY_LIMIT_BYTES`: largest accepted request body (default 8 MiB; import accepts 5 MB).
    pub body_limit_bytes: usize,
}

impl Limits {
    pub fn from_env() -> Self {
        fn num<T: std::str::FromStr + PartialOrd + Default>(key: &str, default: T) -> T {
            std::env::var(key)
                .ok()
                .and_then(|v| v.trim().parse::<T>().ok())
                .filter(|v| *v > T::default())
                .unwrap_or(default)
        }
        Self {
            db_pool_max: num("SOTUN_DB_POOL_MAX", 20),
            request_timeout_secs: num("SOTUN_REQUEST_TIMEOUT_SECS", 60),
            body_limit_bytes: num("SOTUN_BODY_LIMIT_BYTES", 8 * 1024 * 1024),
            large_body_capabilities: &[],
            large_body_limit_bytes: num("SOTUN_LARGE_BODY_LIMIT_BYTES", 64 * 1024 * 1024),
        }
    }
}

pub fn router(state: AppState) -> Router {
    router_with(state, Limits::from_env())
}

pub fn router_with(state: AppState, limits: Limits) -> Router {
    router_with_web(state, limits, Path::new("web/dist"))
}

/// [`router_with`] serving the built web app from `web` (the fallback when it has an `index.html`).
pub fn router_with_web(state: AppState, limits: Limits, web: &Path) -> Router {
    // Start the auth cache listener now rather than on the first request (D-PERF-4).
    let _ = sotun_auth::cache::for_pool(&state.pool);
    let api = Router::new()
        .route("/healthz", get(healthz))
        .route("/api/v1/capabilities", get(capabilities))
        .route("/api/openapi.json", get(openapi_json))
        .route("/api/v1/cap/{id}", post(call_global))
        .route(
            "/api/v1/t/{slug}/cap/{id}",
            // a member is known before the body is read, so only members can send a large one
            post(call_tenant)
                .layer::<_, std::convert::Infallible>(axum::Extension(limits))
                .layer(axum::extract::DefaultBodyLimit::max(
                    limits.body_limit_bytes.max(limits.large_body_limit_bytes),
                )),
        )
        .merge(sotun_auth::router())
        .merge(sotun_tenancy::router())
        .merge(sotun_notify::router())
        .merge(sotun_realtime::router())
        .merge(meta::router())
        .merge(sync::router())
        .merge(rest::router())
        .merge(mcp_http::router())
        .merge(oauth::router())
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(
            axum::http::StatusCode::REQUEST_TIMEOUT,
            std::time::Duration::from_secs(limits.request_timeout_secs),
        ))
        // after the timeout layer: large uploads take longer, and have an idle timeout instead
        .merge(sotun_files::router());
    let app = if web.join("index.html").is_file() {
        api.fallback_service(
            tower_http::services::ServeDir::new(web)
                .fallback(tower_http::services::ServeFile::new(web.join("index.html"))),
        )
    } else {
        api
    };
    app.layer(tower_http::trace::TraceLayer::new_for_http())
        .layer(axum::extract::DefaultBodyLimit::max(
            limits.body_limit_bytes,
        ))
        .with_state(state)
}

async fn healthz(State(pool): State<PgPool>) -> ApiResult<Json<Value>> {
    sotun_db::ping(&pool).await?;
    Ok(Json(
        json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }),
    ))
}

async fn capabilities(State(kernel): State<Kernel>) -> Json<Value> {
    let items = kernel.capabilities_snapshot(Door::Http);
    Json(json!({ "items": items, "apps": kernel.manifests() }))
}

/// OpenAPI 3.1 of this instance, generated from the registry. Public, like `/api/v1/capabilities`.
async fn openapi_json(State(kernel): State<Kernel>, State(cfg): State<Config>) -> Json<Value> {
    Json(openapi::build(&kernel, Some(&cfg.public_url)))
}

/// Empty body means `{}`; anything else must be JSON.
pub(crate) fn parse_body(body: &[u8]) -> Result<Value> {
    if body.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(json!({}));
    }
    serde_json::from_slice(body)
        .map_err(|e| sotun_types::Error::bad_request("request.invalid_json").detail(e.to_string()))
}

pub(crate) fn idem(headers: &HeaderMap) -> Option<String> {
    headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

async fn call_global(
    State(kernel): State<Kernel>,
    MaybeUser(user): MaybeUser,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<Value>> {
    let session = user.as_ref().and_then(|u| u.session.clone());
    let principal = user
        .map(|u| u.principal())
        .unwrap_or_else(Principal::anonymous);
    let ctx = Ctx::new(&kernel, principal, Door::Http)
        .with_idempotency_key(idem(&headers))
        .with_session(session);
    let input = parse_body(&body)?;
    Ok(Json(kernel.execute(ctx, &id, input).await?))
}

async fn call_tenant(
    State(kernel): State<Kernel>,
    axum::Extension(limits): axum::Extension<Limits>,
    tctx: sotun_tenancy::OptTenantCtx,
    sotun_auth::limit::ClientIp(ip): sotun_auth::limit::ClientIp,
    UrlPath((_, id)): UrlPath<(String, String)>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<axum::response::Response> {
    use axum::response::IntoResponse;
    if body.len() > limits.body_limit_bytes
        && !limits.large_body_capabilities.contains(&id.as_str())
    {
        return Err(sotun_types::Error::new(413, "request.too_large").into());
    }
    let slug = tctx.tenant.slug.to_string();
    let anonymous = tctx.principal.user_id.is_none();
    // D-ANON-LIMIT: credential-less writes (not list/get) are rate limited per client address.
    if anonymous && !(id.ends_with(".list") || id.ends_with(".get")) {
        sotun_auth::limit::anon_write_guard(ip.as_deref())?;
    }
    let ctx = Ctx::new(&kernel, tctx.principal, Door::Http)
        .with_idempotency_key(idem(&headers))
        .with_session(tctx.session);
    let input = parse_body(&body)?;
    let out = kernel.execute(ctx, &id, input).await?;
    // D-CAP-DOWNLOAD: a capability that produces bytes stores them as a file and answers
    // `{"$download": {"file_id": "<uuid>"}}`; the HTTP door then sends the client to the normal
    // file download (access check, Range, attachment headers), so no capability returns a stream.
    if let Some(fid) = download_file_id(&out) {
        let to = format!("/api/v1/t/{slug}/files/{fid}");
        return Ok(axum::response::Redirect::to(&to).into_response());
    }
    // D-LIST-ETAG: an anonymous read of a `*.list` capability (public catalogs such as vans)
    // gets a strong ETag over the body and `Cache-Control: no-cache`, so a mobile client can
    // revalidate with `If-None-Match` and receive an empty 304 instead of the whole list.
    if anonymous && id.ends_with(".list") {
        use sha2::{Digest, Sha256};
        let bytes = serde_json::to_vec(&out).unwrap_or_default();
        let digest = Sha256::digest(&bytes);
        let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        let etag = format!("\"{hex}\"");
        let matches = headers
            .get(axum::http::header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(',')
                    .any(|t| t.trim().trim_start_matches("W/") == etag)
            });
        let mut resp = if matches {
            axum::http::StatusCode::NOT_MODIFIED.into_response()
        } else {
            (
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                bytes,
            )
                .into_response()
        };
        resp.headers_mut()
            .insert(axum::http::header::ETAG, etag.parse().unwrap());
        resp.headers_mut().insert(
            axum::http::header::CACHE_CONTROL,
            "no-cache".parse().unwrap(),
        );
        return Ok(resp);
    }
    Ok(Json(out).into_response())
}

/// The file id of a `{"$download": {"file_id": "<uuid>"}}` capability result, if it is one.
fn download_file_id(out: &Value) -> Option<uuid::Uuid> {
    out.get("$download")?
        .get("file_id")?
        .as_str()
        .and_then(|s| uuid::Uuid::try_parse(s).ok())
}

/// Connect, build, bind and serve until Ctrl-C / SIGTERM. Does not migrate (see `sotun migrate`).
pub async fn serve(cfg: Config) -> Result<()> {
    let with_owner = matches!(
        std::env::var("SOTUN_SERVE_WITH_OWNER").as_deref(),
        Ok("1" | "true" | "yes" | "on")
    );
    let cfg = serve_config(cfg, with_owner)?;
    let limits = Limits::from_env();
    let pool = sotun_db::connect(&cfg.database_url, limits.db_pool_max).await?;
    let kernel = build_kernel(&cfg, &pool)?;
    tracing::info!(
        capabilities = kernel.capabilities_snapshot(Door::Internal).len(),
        apps = kernel.manifests().len(),
        "kernel built"
    );
    // job worker + cron scheduler + notification delivery (the engine adds its job handlers)
    let (apps, _) = load_apps(&cfg.apps_dir)?;
    register_code_mailer()?;
    let mut notifiers: Vec<Arc<dyn sotun_notify::Notifier>> =
        vec![Arc::new(sotun_notify::LogNotifier)];
    notifiers.extend(sotun_notify::config::ChannelsConfig::from_env()?.build(&pool)?);
    tracing::info!(
        channels = ?notifiers.iter().map(|n| n.channel()).collect::<Vec<_>>(),
        "notification channels"
    );
    let _background = sotun_engine::spawn_background(
        &kernel,
        &pool,
        apps,
        notifiers,
        sotun_jobs::Worker::new(pool.clone()),
    );
    let mcp = sotun_mcp::McpServer::new(kernel.clone());
    let state = AppState {
        pool,
        cfg: cfg.clone(),
        kernel,
        mcp,
    };
    let listener = tokio::net::TcpListener::bind(cfg.bind)
        .await
        .map_err(|e| sotun_types::Error::unavailable().detail(format!("bind {}: {e}", cfg.bind)))?;
    tracing::info!(
        bind = %cfg.bind,
        db_pool_max = limits.db_pool_max,
        request_timeout_secs = limits.request_timeout_secs,
        body_limit_bytes = limits.body_limit_bytes,
        "sotun listening"
    );
    axum::serve(
        listener,
        router_with(state, limits).into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await
    .map_err(|e| sotun_types::Error::internal().detail(e.to_string()))
}

/// The settings the HTTP server runs with. The server holds only the runtime (RLS-bound) role:
/// an owner URL in its environment is dropped, so a code-execution bug in a request path cannot
/// reach the DDL credential, and tenant schemas are created by `sotun provisioner` (the server
/// files a request and waits briefly). `SOTUN_SERVE_WITH_OWNER=1` keeps the in-process owner
/// path for single-process development and is refused in production.
pub fn serve_config(mut cfg: Config, with_owner: bool) -> Result<Config> {
    if with_owner {
        if cfg.env == RunEnv::Prod {
            return Err(Error::new(500, "config.invalid").detail(
                "SOTUN_SERVE_WITH_OWNER=1 is not allowed with SOTUN_ENV=prod: the server must not hold the owner credential (run `sotun provisioner` instead)",
            ));
        }
        if cfg.owner_url().is_some() {
            tracing::warn!("SOTUN_SERVE_WITH_OWNER=1: serve keeps the owner credential (dev only)");
        }
        return Ok(cfg);
    }
    cfg.owner_database_url.clear();
    tracing::info!(
        "serve holds no owner credential: lazy tenant provisioning is delegated to `sotun provisioner` (run it, or `sotun migrate`, with the owner role)"
    );
    Ok(cfg)
}
/// Resolves on Ctrl-C or SIGTERM.
pub async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
}

/// Email sign-in codes go out through the same SMTP settings as the email channel (no SMTP = codes off).
pub(crate) fn register_code_mailer() -> sotun_types::Result<()> {
    if let Some(smtp) = sotun_notify::config::ChannelsConfig::from_env()?.smtp {
        let tr = Arc::new(sotun_notify::email::SmtpTransport::new(
            &smtp.url, &smtp.from,
        )?);
        sotun_auth::codes::set_mailer(Arc::new(move |to, subject, body| {
            let tr = tr.clone();
            Box::pin(async move {
                use sotun_notify::email::MailTransport as _;
                tr.send(&sotun_notify::email::Mail {
                    to: vec![to],
                    subject,
                    body,
                })
                .await
            })
        }));
    }
    Ok(())
}

#[cfg(test)]
mod download_tests {
    use super::download_file_id;
    use serde_json::json;

    #[test]
    fn download_marker_is_recognised() {
        let id = "0190b6b0-0000-7000-8000-000000000001";
        assert!(download_file_id(&json!({"$download": {"file_id": id}})).is_some());
        assert!(download_file_id(&json!({"$download": {"file_id": "nope"}})).is_none());
        assert!(download_file_id(&json!({"file_id": id})).is_none());
    }
}
