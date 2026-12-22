//! Pipeline tests against a local mock OpenAI-compatible server (no real API, no real keys).

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use sotun_llm::{Config, Llm, Source};

const GOOD: &str = r#"{"items":[{"food_id":"f12","quantity":2,"unit":"x","confidence":0.9}]}"#;
const BAD_SCHEMA: &str = r#"{"items":"nope"}"#;
const FOREIGN: &str = r#"{"items":[{"food_id":"f12","quantity":7,"unit":"x","confidence":0.9}]}"#;

#[derive(Default)]
struct Mock {
    script: Mutex<HashMap<String, VecDeque<Result<String, u16>>>>,
    seen: Mutex<Vec<(String, Value)>>,
}

impl Mock {
    fn push(&self, prov: &str, r: Result<&str, u16>) {
        self.script
            .lock()
            .unwrap()
            .entry(prov.into())
            .or_default()
            .push_back(r.map(String::from));
    }
    fn calls(&self, prov: &str) -> usize {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == prov)
            .count()
    }
}

async fn chat(
    State(m): State<Arc<Mock>>,
    Path(prov): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    m.seen.lock().unwrap().push((prov.clone(), body));
    let next = m
        .script
        .lock()
        .unwrap()
        .get_mut(&prov)
        .and_then(|q| q.pop_front());
    match next.unwrap_or_else(|| Ok(GOOD.to_string())) {
        Ok(content) => Json(json!({
            "choices": [{"message": {"content": content}}],
            "usage": {"prompt_tokens": 11, "completion_tokens": 7}
        }))
        .into_response(),
        Err(code) => StatusCode::from_u16(code).unwrap().into_response(),
    }
}

async fn start() -> (Arc<Mock>, String) {
    let m = Arc::new(Mock::default());
    let app = Router::new()
        .route("/{prov}/v1/chat/completions", post(chat))
        .with_state(m.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (m, base)
}

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "sotun-llm-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/llm")
}

fn cfg(base: &str, data: &std::path::Path, extra: &[(&str, &str)]) -> Config {
    let mut env: HashMap<String, String> = [
        ("SOTUN_LLM_PROVIDERS", "groq,openrouter".to_string()),
        ("GROQ_API_KEY", "k1".into()),
        ("OPENROUTER_API_KEY", "k2".into()),
        ("GROQ_BASE_URL", format!("{base}/groq/v1")),
        ("OPENROUTER_BASE_URL", format!("{base}/openrouter/v1")),
        ("SOTUN_LLM_DATA", data.display().to_string()),
        ("SOTUN_LLM_TIMEOUT_SECS", "5".into()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    for (k, v) in extra {
        env.insert(k.to_string(), v.to_string());
    }
    Config::from_lookup(|k| env.get(k).cloned())
}

fn input(n: u32) -> Value {
    json!({"text": format!("دو تا تخم مرغ ۲ عدد {n}"), "foods": [{"id": "f12", "name": "تخم مرغ"}]})
}

async fn llm(base: &str, extra: &[(&str, &str)]) -> (Llm, PathBuf) {
    let data = tmp("data");
    (
        Llm::load(&fixtures(), cfg(base, &data, extra)).unwrap(),
        data,
    )
}

#[tokio::test]
async fn valid_output_from_first_provider_then_cache() {
    let (m, base) = start().await;
    let (l, _) = llm(&base, &[]).await;
    let a = l.run("food_parse", input(1), "fa").await.unwrap();
    assert_eq!(a.source, Source::Llm);
    assert_eq!(a.provider.as_deref(), Some("groq"));
    let b = l.run("kaveh.llm.food_parse", input(1), "fa").await.unwrap();
    assert_eq!(b.source, Source::Cache);
    assert_eq!(b.output, a.output);
    assert_eq!(m.calls("groq"), 1);
}

#[tokio::test]
async fn missing_key_skips_to_next_provider() {
    let (m, base) = start().await;
    let (l, _) = llm(&base, &[("GROQ_API_KEY", "")]).await;
    let o = l.run("food_parse", input(2), "fa").await.unwrap();
    assert_eq!(o.provider.as_deref(), Some("openrouter"));
    assert_eq!(m.calls("groq"), 0);
}

#[tokio::test]
async fn one_repair_retry_then_ok() {
    let (m, base) = start().await;
    m.push("groq", Ok(BAD_SCHEMA));
    let (l, _) = llm(&base, &[]).await;
    let o = l.run("food_parse", input(3), "fa").await.unwrap();
    assert_eq!(
        (o.source, o.provider.as_deref()),
        (Source::Llm, Some("groq"))
    );
    assert_eq!(m.calls("groq"), 2);
    let sent = m.seen.lock().unwrap();
    let second = sent[1].1["messages"].as_array().unwrap();
    assert_eq!(
        second.len(),
        4,
        "repair adds the bad answer and a correction"
    );
}

#[tokio::test]
async fn two_bad_answers_move_to_next_provider() {
    let (m, base) = start().await;
    m.push("groq", Ok(BAD_SCHEMA));
    m.push("groq", Ok("not json at all"));
    let (l, _) = llm(&base, &[]).await;
    let o = l.run("food_parse", input(4), "fa").await.unwrap();
    assert_eq!(o.provider.as_deref(), Some("openrouter"));
    assert_eq!(m.calls("groq"), 2);
}

#[tokio::test]
async fn bad_keys_everywhere_give_fallback_not_error() {
    let (m, base) = start().await;
    for _ in 0..3 {
        m.push("groq", Err(401));
        m.push("openrouter", Err(401));
    }
    let (l, _) = llm(&base, &[]).await;
    let o = l.run("food_parse", input(5), "fa").await.unwrap();
    assert_eq!(o.source, Source::Fallback);
    assert_eq!(o.output, json!({"items": []}));
    assert_eq!(o.reason.as_deref(), Some("all_providers_failed"));
    // a fallback is never cached
    m.push("groq", Err(401));
    m.push("openrouter", Err(401));
    assert_eq!(
        l.run("food_parse", input(5), "fa").await.unwrap().source,
        Source::Fallback
    );
}

#[tokio::test]
async fn number_guard_treats_foreign_numbers_as_schema_fail() {
    let (m, base) = start().await;
    for _ in 0..4 {
        m.push("groq", Ok(FOREIGN));
        m.push("openrouter", Ok(FOREIGN));
    }
    let (l, data) = llm(&base, &[]).await;
    let o = l.run("food_parse", input(6), "fa").await.unwrap();
    assert_eq!(o.source, Source::Fallback);
    let usage = std::fs::read_to_string(data.join("usage.jsonl")).unwrap();
    assert!(usage.contains("number_fail"));
}

#[tokio::test]
async fn daily_cap_stops_calls() {
    let (m, base) = start().await;
    let (l, _) = llm(&base, &[("SOTUN_LLM_DAILY_CAP", "1")]).await;
    assert_eq!(
        l.run("food_parse", input(7), "fa").await.unwrap().source,
        Source::Llm
    );
    let o = l.run("food_parse", input(8), "fa").await.unwrap();
    assert_eq!(
        (o.source, o.reason.as_deref()),
        (Source::Fallback, Some("capped"))
    );
    assert_eq!(m.calls("groq") + m.calls("openrouter"), 1);
}

#[tokio::test]
async fn kill_switch_and_bad_input_make_no_calls() {
    let (m, base) = start().await;
    let (l, data) = llm(&base, &[]).await;
    let mut bad = input(9);
    bad["email"] = json!("a@b.c");
    let o = l.run("food_parse", bad, "fa").await.unwrap();
    assert_eq!(o.reason.as_deref(), Some("bad_input"));
    l.set_disabled(true);
    assert_eq!(
        l.run("food_parse", input(9), "fa")
            .await
            .unwrap()
            .reason
            .as_deref(),
        Some("disabled")
    );
    l.set_disabled(false);
    std::fs::write(data.join("KILL"), "").unwrap();
    assert_eq!(
        l.run("food_parse", input(9), "fa")
            .await
            .unwrap()
            .reason
            .as_deref(),
        Some("disabled")
    );
    assert_eq!(m.seen.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn usage_rows_hold_no_text_and_sent_log_is_flagged() {
    let (m, base) = start().await;
    let (l, data) = llm(&base, &[]).await;
    l.run("food_parse", input(10), "fa").await.unwrap();
    let usage = std::fs::read_to_string(data.join("usage.jsonl")).unwrap();
    assert!(usage.contains("\"provider\":\"groq\"") && usage.contains("\"prompt_tokens\":11"));
    assert!(!usage.contains("تخم") && !usage.contains("f12") && !usage.contains("k1"));
    assert!(
        !data.join("sent.jsonl").exists(),
        "sent log is off by default"
    );

    let (l2, data2) = llm(&base, &[("SOTUN_LLM_SENT_LOG", "1")]).await;
    l2.run("food_parse", input(11), "fa").await.unwrap();
    let sent = std::fs::read_to_string(data2.join("sent.jsonl")).unwrap();
    assert!(sent.contains("تخم") && !sent.contains("k1") && !sent.contains("Authorization"));
    assert_eq!(m.calls("groq"), 2);
}

#[test]
fn sent_log_keeps_30_days() {
    let data = tmp("prune");
    let s = sotun_llm::store::Store::new(data.clone(), true);
    let now = sotun_llm::store::now();
    let old = now - 31 * sotun_llm::store::DAY;
    std::fs::write(
        data.join("sent.jsonl"),
        format!("{{\"ts\":{old},\"x\":1}}\n{{\"ts\":{now},\"x\":2}}\n"),
    )
    .unwrap();
    s.prune_sent(now + sotun_llm::store::DAY);
    let left = std::fs::read_to_string(data.join("sent.jsonl")).unwrap();
    assert_eq!(left.lines().count(), 1);
    assert!(left.contains("\"x\":2"));
}

#[test]
fn sensitive_binding_fails_the_check() {
    let ok = sotun_llm::check_dir(&fixtures(), &BTreeSet::new()).unwrap();
    assert!(ok.is_empty(), "fixtures are clean: {ok:?}");
    let dir = tmp("sens");
    std::fs::copy(
        fixtures().join("bad_sensitive.yaml.txt"),
        dir.join("bad_sensitive.yaml"),
    )
    .unwrap();
    let binds: BTreeSet<String> = ["profile.injury_notes".to_string()].into();
    let errs = sotun_llm::check_dir(&dir, &binds).unwrap();
    assert_eq!(errs.len(), 2, "{errs:?}");
    assert!(
        Llm::load(&dir, Config::from_lookup(|_| None)).is_err(),
        "load refuses it too"
    );
}

#[test]
fn config_order_and_ollama_url() {
    let env: HashMap<&str, &str> = [
        ("SOTUN_LLM_PROVIDERS", "ollama, groq ,generic:acme"),
        ("OLLAMA_URL", "http://127.0.0.1:11434/"),
        ("ACME_BASE_URL", "http://x/v1"),
    ]
    .into();
    let c = Config::from_lookup(|k| env.get(k).map(|v| v.to_string()));
    let names: Vec<_> = c.providers.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["ollama", "acme"]);
    assert_eq!(c.skipped, ["groq"]);
    assert_eq!(c.providers[0].base_url, "http://127.0.0.1:11434/v1");
    assert_eq!(c.daily_cap, 40);
}

#[test]
fn number_guard_folds_persian_digits() {
    use sotun_llm::schema::foreign_numbers;
    let i = json!({"t": "۳ جلسه و 2.5 ساعت", "n": 70});
    assert!(foreign_numbers(&i, &json!({"s": "3 جلسه، ۲٫۵ ساعت", "x": 70.0}), &[]).is_empty());
    assert_eq!(foreign_numbers(&i, &json!({"s": "9 جلسه"}), &[]), ["9"]);
    assert!(foreign_numbers(&i, &json!({"confidence": 0.8}), &["confidence".into()]).is_empty());
}

#[tokio::test]
async fn http_door_is_always_200_for_known_tasks() {
    let (m, base) = start().await;
    for _ in 0..3 {
        m.push("groq", Err(500));
        m.push("openrouter", Err(500));
    }
    let (l, _) = llm(&base, &[]).await;
    let door = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = door.local_addr().unwrap();
    let app = sotun_llm::http::router(Arc::new(l));
    tokio::spawn(async move { axum::serve(door, app).await.unwrap() });
    let c = reqwest::Client::new();
    let r = c
        .post(format!("http://{addr}/llm/food_parse"))
        .json(&json!({"input": input(12)}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(
        (v["source"].as_str(), v["ok"].as_bool()),
        (Some("fallback"), Some(true))
    );
    let r = c
        .post(format!("http://{addr}/llm/nope"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}
