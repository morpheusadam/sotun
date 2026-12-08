//! The two dev-only endpoints, served next to the app:
//!
//! - `GET /__dev/status`: `{"dev": true, ...}`. The web app asks for it to learn it is running
//!   under `sotun dev` (a production build answers with the SPA page instead, which is not JSON).
//! - `GET /__dev/events`: server-sent events `reloaded`, `unchanged`, `failed` (JSON data, same
//!   shape as [`DevEvent`]). The last event is replayed on connect.

use std::convert::Infallible;

use axum::Router;
use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Json};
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
        "run": hub.run_id(),
        "last": hub.last(),
    }))
}

/// The event as the browser gets it: the [`DevEvent`] JSON plus the `run` id of this process.
fn to_sse(run: u64, ev: DevEvent) -> Result<Event, Infallible> {
    let mut data = serde_json::to_value(&ev).unwrap_or(Value::Null);
    if let Some(o) = data.as_object_mut() {
        o.insert("run".into(), json!(run));
    }
    Ok(Event::default().event(ev.name()).data(data.to_string()))
}

/// Is `host` (the `Host` header, with or without a port) a loopback name? `localhost`, any
/// `*.localhost` and the loopback IP addresses are; everything else is not.
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim();
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        match host.rsplit_once(':') {
            Some((h, port)) if port.bytes().all(|b| b.is_ascii_digit()) => h,
            _ => host,
        }
    };
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    name == "localhost"
        || name.ends_with(".localhost")
        || name
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Refuse a request whose `Host` is not a loopback name. The dev login is public, so without this
/// a web page could reach the dev server through DNS rebinding (its own domain pointed at
/// 127.0.0.1) and sign in as the dev user.
pub async fn loopback_host_only(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let host = req
        .headers()
        .get(axum::http::header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(str::to_owned)
        .or_else(|| req.uri().authority().map(|a| a.to_string()));
    match host {
        Some(h) if !is_loopback_host(&h) => (
            axum::http::StatusCode::MISDIRECTED_REQUEST,
            "sotun dev only answers requests for localhost or a loopback address",
        )
            .into_response(),
        _ => next.run(req).await,
    }
}

async fn events(State(hub): State<Hub>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let run = hub.run_id();
    let closed = hub.closed();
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
    let s = stream::iter(last)
        .chain(live)
        .take_until(closed)
        .map(move |ev| to_sse(run, ev));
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

#[cfg(test)]
mod host_and_shutdown_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    #[test]
    fn loopback_names_pass_and_everything_else_is_refused() {
        for ok in [
            "localhost",
            "localhost:8700",
            "LOCALHOST:8700",
            "localhost.",
            "app.localhost:5173",
            "127.0.0.1",
            "127.0.0.1:8700",
            "127.0.0.9:80",
            "[::1]",
            "[::1]:8700",
        ] {
            assert!(is_loopback_host(ok), "{ok} should be allowed");
        }
        for bad in [
            "evil.example",
            "evil.example:8700",
            "127.0.0.1.evil.example",
            "localhost.evil.example",
            "notlocalhost",
            "192.168.1.5:8700",
            "0.0.0.0:8700",
            "[2001:db8::1]:8700",
            "",
        ] {
            assert!(!is_loopback_host(bad), "{bad} should be refused");
        }
    }

    fn guarded() -> Router {
        Router::new()
            .route("/ping", get(|| async { "pong" }))
            .layer(axum::middleware::from_fn(loopback_host_only))
    }

    async fn status_for(host: Option<&str>) -> StatusCode {
        let mut req = Request::get("/ping");
        if let Some(h) = host {
            req = req.header("host", h);
        }
        guarded()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn a_rebound_host_name_is_refused_with_421() {
        assert_eq!(status_for(Some("127.0.0.1:8700")).await, StatusCode::OK);
        assert_eq!(status_for(Some("localhost:8700")).await, StatusCode::OK);
        assert_eq!(
            status_for(Some("attacker.example:8700")).await,
            StatusCode::MISDIRECTED_REQUEST
        );
        // No Host header at all (HTTP/1.0 tools, in-process requests) is not a rebinding attack.
        assert_eq!(status_for(None).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn the_event_stream_ends_when_the_hub_shuts_down() {
        let hub = Hub::new();
        hub.publish(DevEvent::Unchanged { seq: 3 });
        let resp = router(hub.clone())
            .oneshot(Request::get("/__dev/events").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let mut body = resp.into_body().into_data_stream();
        let first = tokio::time::timeout(std::time::Duration::from_secs(5), body.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let first = String::from_utf8_lossy(&first).into_owned();
        assert!(first.contains("\"seq\":3"), "{first}");
        assert!(
            first.contains(&format!("\"run\":{}", hub.run_id())),
            "events carry the run id: {first}"
        );
        hub.shutdown();
        let end = tokio::time::timeout(std::time::Duration::from_secs(5), body.next())
            .await
            .expect("the stream must end after shutdown, not hang");
        assert!(end.is_none());
    }

    #[tokio::test]
    async fn status_carries_the_run_id() {
        let hub = Hub::new();
        let resp = router(hub.clone())
            .oneshot(Request::get("/__dev/status").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let b = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["run"], json!(hub.run_id()));
    }
}
