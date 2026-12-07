//! Event bus. Events are facts: past tense, owner-namespaced, versioned
//! (`sotun.record.created.v1`). Registered handlers run on spawned tasks with an `Internal`
//! context; live listeners (SSE, MCP notifications) use a broadcast receiver.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::Ctx;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub id: Uuid,
    /// `<owner>.<aggregate>.<past-tense-verb>.v<N>`
    pub kind: String,
    pub tenant_id: Option<Uuid>,
    pub payload: Value,
}

impl Event {
    pub fn new(kind: impl Into<String>, tenant_id: Option<Uuid>, payload: Value) -> Self {
        Self {
            id: Uuid::now_v7(),
            kind: kind.into(),
            tenant_id,
            payload,
        }
    }
}

pub type EventHandler = Arc<dyn Fn(Ctx, Event) -> BoxFuture<'static, ()> + Send + Sync>;

/// Wrap an async fn into an event handler.
pub fn event_handler<F, Fut>(f: F) -> EventHandler
where
    F: Fn(Ctx, Event) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    Arc::new(move |ctx, ev| Box::pin(f(ctx, ev)))
}

pub struct EventBus {
    /// (subscriber name, kind prefix or `*`, handler)
    handlers: Vec<(String, String, EventHandler)>,
    live: broadcast::Sender<Event>,
}

impl EventBus {
    pub(crate) fn new(handlers: Vec<(String, String, EventHandler)>) -> Self {
        let (live, _) = broadcast::channel(1024);
        Self { handlers, live }
    }

    pub(crate) fn emit(&self, ctx: Ctx, event: Event) {
        for (name, pattern, h) in &self.handlers {
            if pattern == "*" || event.kind.starts_with(pattern.as_str()) {
                let fut = h(ctx.clone(), event.clone());
                let name = name.clone();
                if tokio::runtime::Handle::try_current().is_ok() {
                    tokio::spawn(async move {
                        fut.await;
                        tracing::trace!(subscriber = %name, "event handled");
                    });
                }
            }
        }
        let _ = self.live.send(event);
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.live.subscribe()
    }
}
