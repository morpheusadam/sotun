//! # sotun-notify
//!
//! - [`config::ChannelsConfig`]: the optional `email` (SMTP), `webhook` and `telegram` channels, off until env-configured.
//! - [`notify`]: write an inbox row (`sotun.notifications`) inside the caller's transaction,
//!   for one user or (user `None`) for everyone in the tenant.
//! - [`Notifier`]: an outbound channel (email, telegram, webhook). Channels are delivered by a
//!   `notify.deliver` job (see `sotun-jobs`), never inline. [`LogNotifier`] is the dev default.
//! - [`router`]: `GET /api/v1/t/{slug}/notifications`, `POST /api/v1/t/{slug}/notifications/{id}/read`.

pub mod config;
pub mod email;
pub mod fetch;
pub mod push;
pub mod telegram;
mod tls;
pub mod webhook;

use axum::Router;
use axum::extract::{FromRef, Path, State};
use axum::routing::{get, post};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sotun_core::{ApiResult, Json};
use sotun_tenancy::TenantCtx;
use sotun_types::Result;
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notification {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub user_id: Option<Uuid>,
    pub channel: String,
    pub title: String,
    pub body: String,
    pub data: Value,
    #[serde(with = "time::serde::rfc3339::option")]
    pub read_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Notification {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("id")?,
            tenant_id: row.try_get("tenant_id")?,
            user_id: row.try_get("user_id")?,
            channel: row.try_get("channel")?,
            title: row.try_get("title")?,
            body: row.try_get("body")?,
            data: row.try_get("data")?,
            read_at: row.try_get("read_at")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

/// An outbound delivery channel.
pub trait Notifier: Send + Sync + 'static {
    /// Channel key, e.g. `email`, `telegram`, `log`.
    fn channel(&self) -> &'static str;
    fn send<'a>(&'a self, n: &'a Notification) -> BoxFuture<'a, Result<()>>;
}

/// Writes the notification to the tracing log. Dev default.
pub struct LogNotifier;

impl Notifier for LogNotifier {
    fn channel(&self) -> &'static str {
        "log"
    }
    fn send<'a>(&'a self, n: &'a Notification) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            tracing::info!(id = %n.id, tenant = %n.tenant_id, user = ?n.user_id, title = %n.title, "notification");
            Ok(())
        })
    }
}

/// Insert an inbox notification in the tenant of the transaction scope.
pub async fn notify(
    tx: &mut sotun_db::Tx,
    user_id: Option<Uuid>,
    title: &str,
    body: &str,
    data: Value,
) -> Result<Uuid> {
    let id = Uuid::now_v7();
    sqlx::query("insert into sotun.notifications (id, tenant_id, user_id, title, body, data) values ($1, sotun.tid(), $2, $3, $4, $5)")
        .bind(id)
        .bind(user_id)
        .bind(title)
        .bind(body)
        .bind(data)
        .execute(tx.conn())
        .await?;
    Ok(id)
}

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    PgPool: FromRef<S>,
{
    Router::new()
        .route("/api/v1/t/{slug}/notifications", get(list))
        .route("/api/v1/t/{slug}/notifications/{id}/read", post(mark_read))
        .merge(push::router())
}

#[derive(Deserialize)]
struct ListQ {
    #[serde(default)]
    unread: bool,
}

async fn list(
    State(pool): State<PgPool>,
    ctx: TenantCtx,
    q: axum::extract::Query<ListQ>,
) -> ApiResult<Json<Value>> {
    let mut tx = sotun_db::begin(&pool, &ctx.principal).await?;
    let items: Vec<Notification> = sqlx::query_as(
        "select id, tenant_id, user_id, channel, title, body, data, read_at, created_at from sotun.notifications
         where ($1 = false or read_at is null) order by created_at desc limit 100",
    )
    .bind(q.unread)
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(Json(json!({ "items": items })))
}

async fn mark_read(
    State(pool): State<PgPool>,
    ctx: TenantCtx,
    Path((_, id)): Path<(String, Uuid)>,
) -> ApiResult<Json<Value>> {
    let mut tx = sotun_db::begin(&pool, &ctx.principal).await?;
    sqlx::query("update sotun.notifications set read_at = coalesce(read_at, now()) where id = $1")
        .bind(id)
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(Json(json!({ "ok": true })))
}
