//! The stream of dev events: every reload outcome is published here, printed in the terminal and
//! sent to open browser tabs over SSE (`/__dev/events`).

use std::sync::{Arc, Mutex};

use serde::Serialize;
use sotun_types::Error;
use tokio::sync::broadcast;

use crate::diff::Change;

/// The result of one reload attempt.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DevEvent {
    /// New definitions are live.
    Reloaded {
        seq: u64,
        changes: Vec<Change>,
        warnings: Vec<String>,
    },
    /// The files hold what is already live (a save without changes, or an error that was reverted).
    Unchanged { seq: u64 },
    /// The files were invalid or could not be applied; the previous definitions stay live.
    Failed { seq: u64, error: Error },
}

impl DevEvent {
    /// The SSE event name.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Reloaded { .. } => "reloaded",
            Self::Unchanged { .. } => "unchanged",
            Self::Failed { .. } => "failed",
        }
    }
}

/// Broadcasts events and remembers the last one, so a tab that connects late learns the state.
#[derive(Clone)]
pub struct Hub {
    tx: broadcast::Sender<DevEvent>,
    last: Arc<Mutex<Option<DevEvent>>>,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    pub fn new() -> Self {
        Self {
            tx: broadcast::channel(64).0,
            last: Arc::new(Mutex::new(None)),
        }
    }

    pub fn publish(&self, ev: DevEvent) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Some(ev.clone());
        let _ = self.tx.send(ev); // no subscriber is fine
    }

    pub fn last(&self) -> Option<DevEvent> {
        self.last.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The last event (if any) and a receiver of the following ones. Subscribed before the last
    /// event is read, so none is lost in between (one may arrive twice).
    pub fn subscribe(&self) -> (Option<DevEvent>, broadcast::Receiver<DevEvent>) {
        let rx = self.tx.subscribe();
        (self.last(), rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_shape_is_tagged() {
        let ev = DevEvent::Failed {
            seq: 2,
            error: Error::validation(vec![]),
        };
        let v = serde_json::to_value(&ev).unwrap();
        assert_eq!(v["type"], "failed");
        assert_eq!(v["seq"], 2);
        assert_eq!(v["error"]["code"], "validation.failed");
        let ok = serde_json::to_value(DevEvent::Unchanged { seq: 1 }).unwrap();
        assert_eq!(ok["type"], "unchanged");
        assert_eq!(DevEvent::Unchanged { seq: 1 }.name(), "unchanged");
    }

    #[tokio::test]
    async fn late_subscriber_gets_the_last_event_and_new_ones() {
        let hub = Hub::new();
        assert!(hub.last().is_none());
        hub.publish(DevEvent::Unchanged { seq: 1 });
        let (last, mut rx) = hub.subscribe();
        assert_eq!(last, Some(DevEvent::Unchanged { seq: 1 }));
        hub.publish(DevEvent::Unchanged { seq: 2 });
        assert_eq!(rx.recv().await.unwrap(), DevEvent::Unchanged { seq: 2 });
        assert_eq!(hub.last(), Some(DevEvent::Unchanged { seq: 2 }));
    }
}
