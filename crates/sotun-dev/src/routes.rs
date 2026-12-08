//! The two dev-only endpoints, served next to the app:
//!
//! - `GET /__dev/status`: `{"dev": true, ...}`. The web app asks for it to learn it is running
//!   under `sotun dev` (a production build answers with the SPA page instead, which is not JSON).
//! - `GET /__dev/events`: server-sent events `reloaded`, `unchanged`, `failed` (JSON data, same
//!   shape as [`DevEvent`]). The last event is replayed on connect.

use std::convert::Infallible;

use axum::Router;
use axum::extract::State;
use axum::response::Json;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::get;
use futures_util::stream::{self, Stream, StreamExt};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;

use crate::hub::{DevEvent, Hub};
use crate::seed;

pub fn router(hub: Hub) -> Router {
    Router::new()
        .route("/__dev/status", get(status))
        .route("/__dev/events", get(events))
        .with_state(hub)
}

async fn status(State(hub): State<Hub>) -> Json<Value> {
    Json(json!({
        "dev": true,
        "workspace": seed::SLUG,
        "email": seed::EMAIL,
        "last": hub.last(),
    }))
}

fn to_sse(ev: DevEvent) -> Result<Event, Infallible> {
    Ok(Event::default()
        .event(ev.name())
        .data(serde_json::to_string(&ev).unwrap_or_default()))
}

async fn events(State(hub): State<Hub>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let (last, rx) = hub.subscribe();
    let live = stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(ev) => return Some((ev, rx)),
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return None,
            }
        }
    });
    let s = stream::iter(last).chain(live).map(to_sse);
    Sse::new(s).keep_alive(KeepAlive::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn status_says_dev_and_carries_the_last_event() {
        let hub = Hub::new();
        let app = router(hub.clone());
        let get = |app: Router| async move {
            let resp = app
                .oneshot(Request::get("/__dev/status").body(Body::empty()).unwrap())
                .await
                .unwrap();
            let b = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            serde_json::from_slice::<Value>(&b).unwrap()
        };
        let v = get(app.clone()).await;
        assert_eq!(v["dev"], true);
        assert_eq!(v["workspace"], "dev");
        assert!(v["last"].is_null());
        hub.publish(DevEvent::Unchanged { seq: 4 });
        let v = get(app).await;
        assert_eq!(v["last"]["type"], "unchanged");
        assert_eq!(v["last"]["seq"], 4);
    }

    #[tokio::test]
    async fn the_event_stream_replays_the_last_event_and_then_streams_new_ones() {
        let hub = Hub::new();
        hub.publish(DevEvent::Unchanged { seq: 1 });
        let resp = router(hub.clone())
            .oneshot(Request::get("/__dev/events").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            resp.headers().get("content-type").unwrap(),
            "text/event-stream"
        );
        let mut body = resp.into_body().into_data_stream();
        let mut seen = String::new();
        let first = tokio::time::timeout(std::time::Duration::from_secs(5), body.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        seen.push_str(&String::from_utf8_lossy(&first));
        assert!(seen.contains("event: unchanged"), "{seen}");
        hub.publish(DevEvent::Reloaded {
            seq: 2,
            changes: vec![],
            warnings: vec![],
        });
        let next = tokio::time::timeout(std::time::Duration::from_secs(5), body.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let next = String::from_utf8_lossy(&next).into_owned();
        assert!(
            next.contains("event: reloaded") && next.contains("\"seq\":2"),
            "{next}"
        );
    }
}
