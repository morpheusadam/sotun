//! `POST /llm/{task}` with `{"input": {...}, "lang": "fa"}` (task = bare name or `<app>.llm.<task>`).
//! Always HTTP 200 for a known task: `{ok, source: llm|cache|fallback, provider?, reason?, output}`.
//! 404 only for an unknown task. `GET /llm` lists the capabilities.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::engine::Llm;
use crate::error::LlmError;

#[derive(Deserialize)]
struct Req {
    #[serde(default)]
    input: Value,
    #[serde(default)]
    lang: String,
}

pub fn router(llm: Arc<Llm>) -> Router {
    Router::new()
        .route("/llm", get(list))
        .route("/llm/{task}", post(run))
        .with_state(llm)
}

async fn list(State(llm): State<Arc<Llm>>) -> Json<Value> {
    let caps: Vec<Value> = llm
        .capabilities()
        .into_iter()
        .map(|(id, d)| json!({"id": id, "description": d}))
        .collect();
    Json(
        json!({"capabilities": caps, "disabled": llm.is_disabled(), "calls_today": llm.calls_today()}),
    )
}

async fn run(
    State(llm): State<Arc<Llm>>,
    Path(task): Path<String>,
    body: Option<Json<Req>>,
) -> Response {
    let Req { input, lang } = body.map(|b| b.0).unwrap_or(Req {
        input: Value::Null,
        lang: String::new(),
    });
    match llm.run(&task, input, &lang).await {
        Ok(o) => {
            let mut v = serde_json::to_value(&o).unwrap_or_else(|_| json!({}));
            v["ok"] = json!(true);
            Json(v).into_response()
        }
        Err(LlmError::UnknownTask(t)) => (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "code": "llm.unknown_task", "message": format!("unknown task `{t}`")})),
        )
            .into_response(),
        Err(_) => Json(json!({"ok": false, "source": "fallback", "reason": "internal"})).into_response(),
    }
}
