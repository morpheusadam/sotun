//! # sotun-realtime
//!
//! `GET /api/v1/t/{slug}/events` streams kernel events of that tenant as SSE
//! (`event: <kind>`, `id: <event id>`, `data: <Event JSON>`). Optional `?kinds=crm.,sotun.`
//! prefix filter. A keep-alive comment every 15 s. Events the client misses while
//! disconnected are not replayed (clients refetch on reconnect).
//!
//! ## Who sees which event
//!
//! Every subscriber is filtered on its own principal:
//! - **Record events** (payload `app`, `model` and a record `id`, kind `<app>.<model>.<verb>.v1`,
//!   emitted by create, update, workflow transitions) reach a member only when the
//!   `<app>.<model>.get` capability is permitted for them (policy `permit`/`forbid`) and the
//!   record is inside their row scope: with a `when` scope the record is read back through the
//!   store with the subscriber's own access, so what the stream shows is what `get` would show.
//!   Events of a record the subscriber cannot read, of an unknown model, or that can no longer be
//!   read back (hard deleted) are dropped.
//! - **Every other kind** (imports, `sotun.*`, custom kinds) carries no record to check, so only
//!   tenant owners and admins receive it.
//! - Tenant owners, admins and operators receive every event of the tenant.
//!
//! A member's copy of a record event carries only `app`, `model`, `id` and `version`; the workflow
//! keys `transition`, `from` and `to` are kept only when the member may read the workflow's state
//! field (they are that field's values).
//!
//! The principal is fixed when the stream opens, so a stream ends after [`MAX_STREAM_AGE`]: the
//! client reconnects and is checked again (a revoked role or token stops receiving then at the
//! latest). A user may hold at most [`MAX_STREAMS_PER_USER`] open streams; the next one gets `429`.
//!
//! Payloads carry ids and version numbers, never field values: do not put secrets in an event.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{FromRef, Query};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::routing::get;
use futures_util::{Stream, StreamExt};
use sotun_authz::PolicySet;
use sotun_core::ApiError;
use sotun_engine::access_for;
use sotun_kernel::{Ctx, Event, Kernel};
use sotun_mcp::AppCatalog;
use sotun_store::{ModelRef, StoreHandle};
use sotun_tenancy::TenantCtx;
use sotun_types::{Door, Error, Principal};
use sqlx::PgPool;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

/// Open event streams one user may hold at the same time.
pub const MAX_STREAMS_PER_USER: usize = 5;

/// How long one stream stays open. The principal is read once at connect, so this bounds how long
/// a revoked role or token keeps receiving events; clients reconnect on their own.
pub const MAX_STREAM_AGE: Duration = Duration::from_secs(15 * 60);

/// Event name sent once to a stream that fell behind the bus, right before the stream ends: the
/// client should reload what it shows and reconnect.
pub const RESYNC_EVENT: &str = "resync";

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

static OPEN: LazyLock<Mutex<HashMap<Uuid, usize>>> = LazyLock::new(Default::default);

/// One open stream of one user; the slot is given back when the stream is dropped.
struct Slot(Uuid);

impl Slot {
    fn take(user: Uuid) -> Option<Slot> {
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        let n = open.entry(user).or_insert(0);
        if *n >= MAX_STREAMS_PER_USER {
            return None;
        }
        *n += 1;
        Some(Slot(user))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = open.get_mut(&self.0) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                open.remove(&self.0);
            }
        }
    }
}

/// What one subscriber is allowed to see.
struct Subscriber {
    kernel: Kernel,
    principal: Principal,
    tenant: Uuid,
    prefixes: Vec<String>,
    admin: bool,
}

/// `(app, model, record id)` of a record event, `None` for every other event.
fn record_ref(ev: &Event) -> Option<(String, String, Uuid)> {
    let app = ev.payload.get("app")?.as_str()?;
    let model = ev.payload.get("model")?.as_str()?;
    let id: Uuid = ev.payload.get("id")?.as_str()?.parse().ok()?;
    ev.kind
        .strip_prefix(&format!("{app}.{model}."))
        .filter(|rest| rest.ends_with(".v1"))?;
    Some((app.to_string(), model.to_string(), id))
}

impl Subscriber {
    /// The event as this subscriber may see it, `None` when it must not receive it.
    async fn view(&self, ev: &Event) -> Option<Event> {
        if ev.tenant_id != Some(self.tenant) {
            return None;
        }
        if !self.prefixes.is_empty()
            && !self
                .prefixes
                .iter()
                .any(|p| ev.kind.starts_with(p.as_str()))
        {
            return None;
        }
        if self.admin {
            return Some(ev.clone());
        }
        let (app, model, id) = record_ref(ev)?;
        let ctx = Ctx::new(&self.kernel, self.principal.clone(), Door::Http);
        let catalog = ctx.resource::<AppCatalog>().ok()?;
        let app_def = catalog.0.iter().find(|a| a.app == app)?;
        let def = app_def.model(&model)?;
        let cap = format!("{app}.{model}.get");
        if let Ok(policy) = ctx.resource::<PolicySet>() {
            policy.decide(&self.principal, &cap, Door::Http).ok()?;
        }
        let access = access_for(&ctx, &cap, def).ok()?;
        if access.scope.is_some() {
            let store = ctx.resource::<StoreHandle>().ok()?;
            store
                .get(&self.principal, &ModelRef::new(&app, &model), id, &access)
                .await
                .ok()?;
        }
        let readable = |f: &str| {
            access
                .read
                .as_ref()
                .is_none_or(|l| l.iter().any(|x| x == f))
        };
        let state_readable = app_def
            .workflows
            .values()
            .find(|w| w.model == model)
            .is_some_and(|w| readable(&w.field));
        let mut out = ev.clone();
        if let Some(o) = out.payload.as_object_mut() {
            o.retain(|k, _| match k.as_str() {
                "app" | "model" | "id" | "version" => true,
                "transition" | "from" | "to" => state_readable,
                _ => false,
            });
        }
        Some(out)
    }
}

/// End `s` after `age` (the stream's principal is only checked at connect).
fn bounded<S: Stream>(s: S, age: Duration) -> impl Stream<Item = S::Item> {
    s.take_until(tokio::time::sleep(age))
}

async fn events(
    axum::extract::State(kernel): axum::extract::State<Kernel>,
    ctx: TenantCtx,
    Query(q): Query<EventsQ>,
) -> Result<Sse<impl Stream<Item = Result<SseEvent, Infallible>>>, ApiError> {
    let user = ctx.principal.user_id.unwrap_or(ctx.tenant.id);
    let slot = Slot::take(user).ok_or_else(|| {
        Error::too_many_requests(10).detail(format!(
            "at most {MAX_STREAMS_PER_USER} open event streams per user"
        ))
    })?;
    let sub = Arc::new(Subscriber {
        kernel: kernel.clone(),
        admin: ctx.principal.is_tenant_admin(),
        principal: ctx.principal.clone(),
        tenant: ctx.tenant.id,
        prefixes: q
            .kinds
            .map(|k| {
                k.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
    });
    // A client that falls behind the bus (a slow reader, a burst of thousands of rows) gets one
    // `resync` event with the number of missed events and the stream ends, so it reloads instead
    // of silently missing changes (PER-6).
    let stream = futures_util::stream::unfold(
        (kernel.subscribe(), sub, slot, false),
        |(mut rx, sub, slot, done)| async move {
            if done {
                return None;
            }
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        let Some(ev) = sub.view(&ev).await else {
                            continue;
                        };
                        let Ok(data) = serde_json::to_string(&ev) else {
                            continue;
                        };
                        let out = SseEvent::default()
                            .event(ev.kind.clone())
                            .id(ev.id.to_string())
                            .data(data);
                        return Some((Ok(out), (rx, sub, slot, false)));
                    }
                    Err(RecvError::Lagged(missed)) => {
                        let out = SseEvent::default()
                            .event(RESYNC_EVENT)
                            .data(serde_json::json!({ "missed": missed }).to_string());
                        return Some((Ok(out), (rx, sub, slot, true)));
                    }
                    Err(RecvError::Closed) => return None,
                }
            }
        },
    );
    Ok(Sse::new(bounded(stream, MAX_STREAM_AGE))
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;

    #[tokio::test]
    async fn a_stream_ends_after_its_age() {
        let s = bounded(stream::pending::<u8>(), Duration::from_millis(30));
        let done = tokio::time::timeout(Duration::from_secs(5), s.collect::<Vec<_>>()).await;
        assert!(matches!(done, Ok(v) if v.is_empty()), "the stream must end");
    }
}
