//! # sotun-realtime
//!
//! `GET /api/v1/t/{slug}/events` streams kernel events of that tenant as SSE
//! (`event: <kind>`, `id: <event id>`, `data: <Event JSON>`). Optional `?kinds=crm.,sotun.`
//! prefix filter. A keep-alive comment every 15 s. Events the client misses while
//! disconnected are not replayed (clients refetch on reconnect).
//!
//! Row-level visibility of event payloads is the emitter's job: emit ids + changed field
//! names, not secret values.

use std::convert::Infallible;
use std::time::Duration;

use axum::Router;
use axum::extract::{FromRef, Query};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::routing::get;
use futures_util::{Stream, StreamExt};
use sotun_kernel::Kernel;
use sotun_tenancy::TenantCtx;
use sqlx::PgPool;
use tokio_stream::wrappers::BroadcastStream;

#[derive(serde::Deserialize, Default)]
pub struct EventsQ {
    pub kinds: Option<String>,
}

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    PgPool: FromRef<S>,
    Kernel: FromRef<S>,
{
    Router::new().route("/api/v1/t/{slug}/events", get(events))
}

async fn events(
    axum::extract::State(kernel): axum::extract::State<Kernel>,
    ctx: TenantCtx,
    Query(q): Query<EventsQ>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let tenant = ctx.tenant.id;
    let prefixes: Vec<String> = q
        .kinds
        .map(|k| {
            k.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let stream = BroadcastStream::new(kernel.subscribe()).filter_map(move |r| {
        let prefixes = prefixes.clone();
        async move {
            let ev = r.ok()?;
            if ev.tenant_id != Some(tenant) {
                return None;
            }
            if !prefixes.is_empty() && !prefixes.iter().any(|p| ev.kind.starts_with(p.as_str())) {
                return None;
            }
            let data = serde_json::to_string(&ev).ok()?;
            Some(Ok(SseEvent::default()
                .event(ev.kind.clone())
                .id(ev.id.to_string())
                .data(data)))
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}
