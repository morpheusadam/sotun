//! The hot-swappable front of the dev server. The HTTP listener serves one outer router for the
//! whole life of the process; the real router (built from the current definitions) sits behind a
//! lock and is replaced on every successful reload. Requests already running finish on the router
//! they started on; new requests see the new one.

use std::sync::{Arc, RwLock};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::Request;
use axum::response::Response;
use tower::ServiceExt;

#[derive(Clone)]
pub struct Swap {
    inner: Arc<RwLock<Router>>,
}

impl Swap {
    pub fn new(initial: Router) -> Self {
        Self {
            inner: Arc::new(RwLock::new(initial)),
        }
    }

    /// Make `next` the router new requests go to.
    pub fn replace(&self, next: Router) {
        *self.inner.write().unwrap_or_else(|e| e.into_inner()) = next;
    }

    fn current(&self) -> Router {
        self.inner.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// A router that forwards everything to the current inner router.
    pub fn router(&self) -> Router {
        Router::new().fallback(forward).with_state(self.clone())
    }
}

async fn forward(State(swap): State<Swap>, req: Request<Body>) -> Response {
    match swap.current().oneshot(req).await {
        Ok(resp) => resp,
        Err(never) => match never {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use tower::ServiceExt;

    async fn body_of(app: Router, uri: &str) -> (u16, String) {
        let resp = app
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    fn says(text: &'static str) -> Router {
        Router::new().route("/hello", get(move || async move { text }))
    }

    #[tokio::test]
    async fn forwards_to_the_current_router() {
        let swap = Swap::new(says("one"));
        let front = swap.router();
        assert_eq!(body_of(front.clone(), "/hello").await, (200, "one".into()));
        assert_eq!(body_of(front, "/nope").await.0, 404);
    }

    #[tokio::test]
    async fn replacing_takes_effect_for_the_same_front_router() {
        let swap = Swap::new(says("one"));
        let front = swap.router();
        assert_eq!(body_of(front.clone(), "/hello").await.1, "one");
        swap.replace(says("two"));
        assert_eq!(body_of(front.clone(), "/hello").await.1, "two");
        // A route that only the new router has appears; one that only the old had is gone.
        swap.replace(Router::new().route("/extra", get(|| async { "x" })));
        assert_eq!(body_of(front.clone(), "/extra").await, (200, "x".into()));
        assert_eq!(body_of(front, "/hello").await.0, 404);
    }

    #[tokio::test]
    async fn a_request_in_flight_finishes_on_the_router_it_started_on() {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
        let (go_tx, go_rx) = tokio::sync::oneshot::channel::<()>();
        let started = Arc::new(std::sync::Mutex::new(Some(started_tx)));
        let go = Arc::new(tokio::sync::Mutex::new(Some(go_rx)));
        let slow = Router::new().route(
            "/slow",
            get(move || {
                let started = started.clone();
                let go = go.clone();
                async move {
                    if let Some(tx) = started.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = go.lock().await.take() {
                        let _ = rx.await;
                    }
                    "old"
                }
            }),
        );
        let swap = Swap::new(slow);
        let front = swap.router();
        let pending = tokio::spawn(body_of(front.clone(), "/slow"));
        started_rx.await.unwrap();
        swap.replace(says("new"));
        // New requests already see the new router while the old one is still busy.
        assert_eq!(body_of(front, "/hello").await.1, "new");
        go_tx.send(()).unwrap();
        assert_eq!(pending.await.unwrap(), (200, "old".into()));
    }
}
