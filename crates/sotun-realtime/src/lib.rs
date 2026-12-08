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
//! The principal is fixed when the stream opens: a role change takes effect on reconnect.
//! A user may hold at most [`MAX_STREAMS_PER_USER`] open streams; the next one gets `429`.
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
use tokio_stream::wrappers::BroadcastStream;
use uuid::Uuid;

/// Open event streams one user may hold at the same time.
pub const MAX_STREAMS_PER_USER: usize = 5;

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
    async fn may_see(&self, ev: &Event) -> bool {
        if ev.tenant_id != Some(self.tenant) {
            return false;
        }
        if !self.prefixes.is_empty()
            && !self
                .prefixes
                .iter()
                .any(|p| ev.kind.starts_with(p.as_str()))
        {
            return false;
        }
        if self.admin {
            return true;
        }
        let Some((app, model, id)) = record_ref(ev) else {
            return false;
        };
        let ctx = Ctx::new(&self.kernel, self.principal.clone(), Door::Http);
        let Ok(catalog) = ctx.resource::<AppCatalog>() else {
            return false;
        };
        let Some(def) = catalog
            .0
            .iter()
            .find(|a| a.app == app)
            .and_then(|a| a.model(&model))
        else {
            return false;
        };
        let cap = format!("{app}.{model}.get");
        if let Ok(policy) = ctx.resource::<PolicySet>()
            && policy.decide(&self.principal, &cap, Door::Http).is_err()
        {
            return false;
        }
        let Ok(access) = access_for(&ctx, &cap, def) else {
            return false;
        };
        if access.scope.is_none() {
            return true;
        }
        let Ok(store) = ctx.resource::<StoreHandle>() else {
            return false;
        };
        store
            .get(&self.principal, &ModelRef::new(&app, &model), id, &access)
            .await
            .is_ok()
    }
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
    let slot = Arc::new(slot);
    let stream = BroadcastStream::new(kernel.subscribe()).filter_map(move |r| {
        let sub = sub.clone();
        let slot = slot.clone();
        async move {
            let _slot = slot;
            let ev = r.ok()?;
            if !sub.may_see(&ev).await {
                return None;
            }
            let data = serde_json::to_string(&ev).ok()?;
            Some(Ok(SseEvent::default()
                .event(ev.kind.clone())
                .id(ev.id.to_string())
                .data(data)))
        }
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}
