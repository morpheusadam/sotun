//! Push channel abstraction (D-PUSH, DP App G5).
//!
//! - Device registry: `POST/GET /api/v1/t/{slug}/push/devices`, `DELETE .../{id}` (caller sees only own rows).
//! - [`PushNotifier`]: channel `push`; delivers an inbox notification to the devices of its user through a
//!   [`PushProvider`]. Providers: [`LocalPush`] (counts and logs, no network; `SOTUN_PUSH=local`) and an
//!   FCM adapter that is a stub, refused with a clear error until a free Firebase project exists.
use crate::Notification;
use crate::Notifier;
use axum::Router;
use axum::extract::{FromRef, Path, State};
use axum::routing::{delete, get};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use sotun_core::{ApiResult, Json};
use sotun_tenancy::TenantCtx;
use sotun_types::{Error, Result};
use sqlx::PgPool;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

/// A push transport. `tokens` are the device tokens of one user.
pub trait PushProvider: Send + Sync + 'static {
    fn name(&self) -> &'static str;
    fn send<'a>(&'a self, tokens: &'a [String], n: &'a Notification) -> BoxFuture<'a, Result<()>>;
}

/// No network: logs the delivery and counts it. Dev default.
#[derive(Default)]
pub struct LocalPush {
    pub sent: AtomicU64,
}

impl PushProvider for LocalPush {
    fn name(&self) -> &'static str {
        "local"
    }
    fn send<'a>(&'a self, tokens: &'a [String], n: &'a Notification) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.sent.fetch_add(tokens.len() as u64, Ordering::Relaxed);
            tracing::info!(id = %n.id, devices = tokens.len(), title = %n.title, "push (local)");
            Ok(())
        })
    }
}

/// FCM adapter placeholder: off until a free Firebase project exists (no keys, no SDK, no network).
pub struct FcmPush;

impl PushProvider for FcmPush {
    fn name(&self) -> &'static str {
        "fcm"
    }
    fn send<'a>(&'a self, _: &'a [String], _: &'a Notification) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Err(bad("push provider fcm is not enabled yet")) })
    }
}

fn bad(msg: impl Into<String>) -> Error {
    Error::bad_request("push.invalid").detail(msg)
}

/// Provider chosen by `SOTUN_PUSH` (`local` | `fcm`); unset = channel off.
pub fn provider_from(value: Option<&str>) -> Result<Option<Arc<dyn PushProvider>>> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some("local") => Ok(Some(Arc::new(LocalPush::default()))),
        Some("fcm") => Ok(Some(Arc::new(FcmPush))),
        Some(o) => Err(bad(format!("SOTUN_PUSH must be local or fcm, got {o}"))),
    }
}

pub struct PushNotifier {
    pool: PgPool,
    provider: Arc<dyn PushProvider>,
}

impl PushNotifier {
    pub fn new(pool: PgPool, provider: Arc<dyn PushProvider>) -> Self {
        Self { pool, provider }
    }
}

impl Notifier for PushNotifier {
    fn channel(&self) -> &'static str {
        "push"
    }
    fn send<'a>(&'a self, n: &'a Notification) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let Some(user) = n.user_id else { return Ok(()) };
            let mut tx = sotun_db::begin_scoped(&self.pool, Some(user), Some(n.tenant_id)).await?;
            let tokens: Vec<String> = sqlx::query_scalar("select token from sotun.push_devices")
                .fetch_all(tx.conn())
                .await?;
            tx.commit().await?;
            if tokens.is_empty() {
                return Ok(());
            }
            self.provider.send(&tokens, n).await
        })
    }
}

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    PgPool: FromRef<S>,
{
    Router::new()
        .route("/api/v1/t/{slug}/push/devices", get(list).post(register))
        .route("/api/v1/t/{slug}/push/devices/{id}", delete(remove))
}

#[derive(Deserialize)]
struct Register {
    token: String,
    platform: String,
}

async fn register(
    State(pool): State<PgPool>,
    ctx: TenantCtx,
    Json(b): Json<Register>,
) -> ApiResult<Json<Value>> {
    if !["android", "ios", "web"].contains(&b.platform.as_str())
        || !(8..=4096).contains(&b.token.len())
    {
        return Err(bad("platform must be android, ios or web and token 8-4096 chars").into());
    }
    let mut tx = sotun_db::begin(&pool, &ctx.principal).await?;
    let id: Uuid = sqlx::query_scalar(
        "insert into sotun.push_devices (id, tenant_id, user_id, platform, token)
         values ($1, sotun.tid(), sotun.uid(), $2, $3)
         on conflict (tenant_id, token) do update set last_seen_at = now(), platform = excluded.platform
         returning id",
    )
    .bind(Uuid::now_v7())
    .bind(&b.platform)
    .bind(&b.token)
    .fetch_one(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "id": id })))
}

async fn list(State(pool): State<PgPool>, ctx: TenantCtx) -> ApiResult<Json<Value>> {
    let mut tx = sotun_db::begin(&pool, &ctx.principal).await?;
    let rows: Vec<(Uuid, String)> =
        sqlx::query_as("select id, platform from sotun.push_devices order by created_at desc")
            .fetch_all(tx.conn())
            .await?;
    tx.commit().await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, p)| json!({ "id": id, "platform": p }))
        .collect();
    Ok(Json(json!({ "items": items })))
}

async fn remove(
    State(pool): State<PgPool>,
    ctx: TenantCtx,
    Path((_, id)): Path<(String, Uuid)>,
) -> ApiResult<Json<Value>> {
    let mut tx = sotun_db::begin(&pool, &ctx.principal).await?;
    sqlx::query("delete from sotun.push_devices where id = $1")
        .bind(id)
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(Json(json!({ "ok": true })))
}
