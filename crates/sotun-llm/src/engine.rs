//! The pipeline: cache -> provider (schema + number guard, 1 repair retry) -> next provider -> fallback.
//! Provider trouble never becomes an error for the caller.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use jsonschema::Validator;
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::{Config, Provider};
use crate::error::{LlmError, Result};
use crate::schema;
use crate::store::{self, Store};
use crate::task::{self, Task};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Llm,
    Cache,
    Fallback,
}

#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub output: Value,
    pub source: Source,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Why the fallback was used (never provider text): disabled, bad_input, capped, all_providers_failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

struct Loaded {
    task: Task,
    validator: Validator,
}

pub struct Llm {
    config: Config,
    tasks: BTreeMap<String, Loaded>,
    store: Store,
    killed: AtomicBool,
    clients: BTreeMap<String, reqwest::Client>,
}

enum Fail {
    /// Network, HTTP status or unreadable answer: go to the next provider.
    Transport,
    /// The answer parsed but broke the schema or the number guard: one repair retry.
    Content(String, String),
}

struct Reply {
    content: String,
    tokens: (u64, u64),
}

impl Llm {
    /// Load tasks from `tasks_dir` (the app's `llm/` folder). Task files must pass [`Task::check`].
    pub fn load(tasks_dir: &Path, config: Config) -> Result<Self> {
        let mut tasks = BTreeMap::new();
        for t in task::load_dir(tasks_dir)? {
            let errs = t.check(&Default::default());
            if let Some(e) = errs.first() {
                return Err(LlmError::TaskFile {
                    file: t.capability(),
                    msg: e.clone(),
                });
            }
            let validator =
                schema::compile(&t.output_schema).map_err(|msg| LlmError::TaskFile {
                    file: t.capability(),
                    msg,
                })?;
            tasks.insert(t.task.clone(), Loaded { task: t, validator });
        }
        crate::tls::ensure_crypto_provider();
        let mut clients = BTreeMap::new();
        for p in &config.providers {
            let mut b = reqwest::Client::builder()
                .timeout(config.timeout)
                .user_agent("sotun-llm/1");
            if p.use_proxy
                && let Some(proxy) = &config.proxy
                && let Ok(px) = reqwest::Proxy::all(proxy)
            {
                b = b.proxy(px);
            }
            clients.insert(
                p.name.clone(),
                b.build().map_err(|e| LlmError::TaskFile {
                    file: p.name.clone(),
                    msg: e.to_string(),
                })?,
            );
        }
        let store = Store::new(config.data_dir.clone(), config.sent_log);
        let killed = AtomicBool::new(config.disabled);
        Ok(Llm {
            config,
            tasks,
            store,
            killed,
            clients,
        })
    }

    /// Kill switch at runtime (the env flag and the `<data>/KILL` file work too).
    pub fn set_disabled(&self, off: bool) {
        self.killed.store(off, Ordering::SeqCst);
    }

    pub fn is_disabled(&self) -> bool {
        self.killed.load(Ordering::SeqCst) || self.store.killed()
    }

    pub fn calls_today(&self) -> u32 {
        self.store.calls_today(store::now())
    }

    /// `(capability id, description)` of every loaded task.
    pub fn capabilities(&self) -> Vec<(String, String)> {
        self.tasks
            .values()
            .map(|l| (l.task.capability(), l.task.description.clone()))
            .collect()
    }

    fn find(&self, name: &str) -> Option<&Loaded> {
        self.tasks
            .get(name)
            .or_else(|| self.tasks.values().find(|l| l.task.capability() == name))
    }

    /// Run a task by bare name or capability id. `Err` only for an unknown task.
    pub async fn run(&self, name: &str, input: Value, lang: &str) -> Result<Outcome> {
        let l = self
            .find(name)
            .ok_or_else(|| LlmError::UnknownTask(name.to_string()))?;
        Ok(self.pipeline(l, input, lang).await)
    }

    fn fallback(l: &Loaded, reason: &str) -> Outcome {
        Outcome {
            output: l.task.fallback_output.clone(),
            source: Source::Fallback,
            provider: None,
            reason: Some(reason.into()),
        }
    }

    async fn pipeline(&self, l: &Loaded, input: Value, lang: &str) -> Outcome {
        let t = &l.task;
        let name = t.task.as_str();
        let now = store::now();
        if self.is_disabled() {
            self.store
                .usage(name, "-", "disabled", false, (0, 0), 0, now);
            return Self::fallback(l, "disabled");
        }
        if t.validate_input(&input).is_err() {
            self.store
                .usage(name, "-", "bad_input", false, (0, 0), 0, now);
            return Self::fallback(l, "bad_input");
        }
        let lang = if lang == "en" { "en" } else { "fa" };
        let key = store::cache_key(&t.capability(), t.version, lang, &input);
        if let Some(output) = self.store.cache_get(&key, now) {
            self.store
                .usage(name, "-", "cache_hit", false, (0, 0), 0, now);
            return Outcome {
                output,
                source: Source::Cache,
                provider: None,
                reason: None,
            };
        }
        let schema_text = serde_json::to_string(&t.output_schema).unwrap_or_default();
        let system = format!(
            "{}\n\nAnswer with ONE JSON object only, no other text, matching this JSON Schema:\n{schema_text}",
            t.system_prompt(lang)
        );
        let user = serde_json::to_string(&input).unwrap_or_default();
        for p in &self.config.providers {
            let mut messages = vec![
                json!({"role": "system", "content": system}),
                json!({"role": "user", "content": user}),
            ];
            for attempt in 0..2 {
                if self.store.calls_today(store::now()) >= self.config.daily_cap {
                    self.store
                        .usage(name, &p.name, "capped", false, (0, 0), 0, store::now());
                    return Self::fallback(l, "capped");
                }
                match self.attempt(l, p, &messages, &input).await {
                    Ok(output) => {
                        self.store
                            .cache_put(&key, &output, t.cache_ttl_days, store::now());
                        return Outcome {
                            output,
                            source: Source::Llm,
                            provider: Some(p.name.clone()),
                            reason: None,
                        };
                    }
                    Err(Fail::Transport) => break,
                    Err(Fail::Content(raw, why)) if attempt == 0 => {
                        messages.push(json!({"role": "assistant", "content": raw}));
                        messages.push(json!({"role": "user", "content": format!(
                            "That answer is not valid: {why}. Answer again with ONE corrected JSON object only. \
                             Use only numbers that appear in my input."
                        )}));
                    }
                    Err(Fail::Content(..)) => break,
                }
            }
        }
        Self::fallback(l, "all_providers_failed")
    }

    /// One provider call + checks. Writes the usage row (status only) and the sent log.
    async fn attempt(
        &self,
        l: &Loaded,
        p: &Provider,
        messages: &[Value],
        input: &Value,
    ) -> std::result::Result<Value, Fail> {
        let t = &l.task;
        let started = Instant::now();
        self.store.sent(
            &t.task,
            &p.name,
            &Value::Array(messages.to_vec()),
            store::now(),
        );
        let res = self.call(p, messages, t).await;
        let ms = started.elapsed().as_millis();
        let at = store::now();
        let reply = match res {
            Ok(r) => r,
            Err(status) => {
                self.store
                    .usage(&t.task, &p.name, &status, true, (0, 0), ms, at);
                return Err(Fail::Transport);
            }
        };
        let fail = |status: &str, why: String| {
            self.store
                .usage(&t.task, &p.name, status, true, reply.tokens, ms, at);
            Err(Fail::Content(reply.content.clone(), why))
        };
        let Some(out) = extract_json(&reply.content) else {
            return fail("not_json", "it was not a JSON object".into());
        };
        let errs = schema::errors(&l.validator, &out);
        if !errs.is_empty() {
            let short: Vec<_> = errs.into_iter().take(3).collect();
            return fail("schema_fail", short.join("; "));
        }
        if t.number_guard {
            let bad = schema::foreign_numbers(input, &out, &t.number_guard_skip);
            if !bad.is_empty() {
                return fail(
                    "number_fail",
                    format!("numbers {} are not in the input", bad.join(", ")),
                );
            }
        }
        self.store
            .usage(&t.task, &p.name, "ok", true, reply.tokens, ms, at);
        Ok(out)
    }

    /// POST /chat/completions. `Err` carries only a short status word for the usage row.
    async fn call(
        &self,
        p: &Provider,
        messages: &[Value],
        t: &Task,
    ) -> std::result::Result<Reply, String> {
        let client = self.clients.get(&p.name).ok_or("no_client")?;
        let mut req = client
            .post(format!(
                "{}/chat/completions",
                p.base_url.trim_end_matches('/')
            ))
            .json(&json!({
                "model": p.model, "messages": messages, "temperature": t.temperature,
                "max_tokens": t.max_tokens, "response_format": {"type": "json_object"}
            }));
        if let Some(k) = &p.api_key {
            req = req.bearer_auth(k);
        }
        let resp = req.send().await.map_err(|e| {
            if e.is_timeout() {
                "timeout".to_string()
            } else {
                "network".to_string()
            }
        })?;
        let code = resp.status();
        if !code.is_success() {
            return Err(format!("http_{}", code.as_u16()));
        }
        let body: Value = resp.json().await.map_err(|_| "bad_body".to_string())?;
        let content = body["choices"][0]["message"]["content"]
            .as_str()
            .ok_or("no_content")?
            .to_string();
        let tokens = (
            body["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
            body["usage"]["completion_tokens"].as_u64().unwrap_or(0),
        );
        Ok(Reply { content, tokens })
    }
}

/// The JSON object inside a model answer (tolerates code fences and chatter around it).
fn extract_json(s: &str) -> Option<Value> {
    let (a, b) = (s.find('{')?, s.rfind('}')?);
    (a < b)
        .then(|| serde_json::from_str(&s[a..=b]).ok())
        .flatten()
        .filter(Value::is_object)
}
