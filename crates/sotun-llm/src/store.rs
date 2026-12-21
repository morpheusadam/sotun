//! File-backed cache, usage rows, the "what was sent" log and the daily call counter.
//! Usage rows never hold prompt or response text; only the sent log does, and only behind a flag.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const DAY: u64 = 86_400;
const SENT_KEEP_DAYS: u64 = 30;

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Stable text for a JSON value: object keys sorted (serde_json maps are ordered by key).
fn canonical(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

pub fn cache_key(task: &str, version: u32, lang: &str, input: &Value) -> String {
    let mut h = Sha256::new();
    h.update(format!("{task}\n{version}\n{lang}\n{}", canonical(input)));
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

pub struct Store {
    dir: PathBuf,
    sent_log: bool,
    counter: Mutex<(u64, u32)>,
    last_prune: Mutex<u64>,
}

impl Store {
    pub fn new(dir: PathBuf, sent_log: bool) -> Self {
        let _ = std::fs::create_dir_all(dir.join("cache"));
        let s = Store {
            dir,
            sent_log,
            counter: Mutex::new((0, 0)),
            last_prune: Mutex::new(0),
        };
        s.prune_sent(now());
        s
    }

    pub fn killed(&self) -> bool {
        self.dir.join("KILL").exists()
    }

    pub fn cache_get(&self, key: &str, at: u64) -> Option<Value> {
        let text = std::fs::read_to_string(self.dir.join("cache").join(key)).ok()?;
        let v: Value = serde_json::from_str(&text).ok()?;
        (v["exp"].as_u64()? > at).then(|| v["output"].clone())
    }

    pub fn cache_put(&self, key: &str, output: &Value, ttl_days: u32, at: u64) {
        let body = json!({"exp": at + u64::from(ttl_days) * DAY, "output": output});
        let _ = std::fs::write(self.dir.join("cache").join(key), body.to_string());
    }

    fn append(&self, file: &str, row: &Value) {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join(file))
        {
            let _ = writeln!(f, "{row}");
        }
    }

    /// One usage row: provider, tokens, latency, status. `call` = a real provider request (counts for the cap).
    #[allow(clippy::too_many_arguments)]
    pub fn usage(
        &self,
        task: &str,
        provider: &str,
        status: &str,
        call: bool,
        tokens: (u64, u64),
        latency_ms: u128,
        at: u64,
    ) {
        if call {
            let mut c = self.counter.lock().unwrap_or_else(|e| e.into_inner());
            if c.0 != at / DAY {
                *c = (at / DAY, self.count_calls(at / DAY));
            }
            c.1 += 1;
        }
        self.append(
            "usage.jsonl",
            &json!({"ts": at, "day": at / DAY, "task": task, "provider": provider, "status": status,
                    "call": call, "prompt_tokens": tokens.0, "completion_tokens": tokens.1,
                    "latency_ms": latency_ms as u64}),
        );
    }

    fn count_calls(&self, day: u64) -> u32 {
        let Ok(text) = std::fs::read_to_string(self.dir.join("usage.jsonl")) else {
            return 0;
        };
        text.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|r| r["day"] == day && r["call"] == true)
            .count() as u32
    }

    pub fn calls_today(&self, at: u64) -> u32 {
        let mut c = self.counter.lock().unwrap_or_else(|e| e.into_inner());
        if c.0 != at / DAY {
            *c = (at / DAY, self.count_calls(at / DAY));
        }
        c.1
    }

    /// "What was sent": the messages that left the server. Only when the flag is on; 30 days kept.
    pub fn sent(&self, task: &str, provider: &str, messages: &Value, at: u64) {
        if !self.sent_log {
            return;
        }
        self.prune_sent(at);
        self.append(
            "sent.jsonl",
            &json!({"ts": at, "task": task, "provider": provider, "messages": messages}),
        );
    }

    /// Drop sent-log rows older than 30 days (at most once a day).
    pub fn prune_sent(&self, at: u64) {
        {
            let mut last = self.last_prune.lock().unwrap_or_else(|e| e.into_inner());
            if *last / DAY == at / DAY && *last != 0 {
                return;
            }
            *last = at;
        }
        let path = self.dir.join("sent.jsonl");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let cutoff = at.saturating_sub(SENT_KEEP_DAYS * DAY);
        let kept: Vec<&str> = text
            .lines()
            .filter(|l| {
                serde_json::from_str::<Value>(l)
                    .ok()
                    .and_then(|r| r["ts"].as_u64())
                    .is_some_and(|ts| ts >= cutoff)
            })
            .collect();
        let mut out = kept.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = std::fs::write(path, out);
    }
}
