//! Environment-driven configuration. Keys live only in the server env (never in the repo).
//!
//! - `SOTUN_LLM_PROVIDERS`: order, e.g. `groq,openrouter,ollama` (default). Any other name is a
//!   generic OpenAI-compatible provider read from `<NAME>_BASE_URL`, `<NAME>_API_KEY`, `<NAME>_MODEL`.
//! - `GROQ_API_KEY`, `OPENROUTER_API_KEY`, `OLLAMA_URL`; each also has `_MODEL` and (not ollama) `_BASE_URL`.
//! - `SOTUN_LLM_PROXY` (optional, not used for ollama), `SOTUN_LLM_TIMEOUT_SECS` (20),
//!   `SOTUN_LLM_DAILY_CAP` (40), `SOTUN_LLM_DATA` (`./llm-data`), `SOTUN_LLM_SENT_LOG=1`,
//!   `SOTUN_LLM_DISABLED=1` (kill switch; the file `<data>/KILL` works too).

use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Provider {
    pub name: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub use_proxy: bool,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub providers: Vec<Provider>,
    /// Providers named in the order but left out (no key / no URL); names only.
    pub skipped: Vec<String>,
    pub proxy: Option<String>,
    pub timeout: Duration,
    pub daily_cap: u32,
    pub data_dir: PathBuf,
    pub sent_log: bool,
    pub disabled: bool,
}

impl Config {
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let get = |k: &str| {
            get(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let order = get("SOTUN_LLM_PROVIDERS").unwrap_or_else(|| "groq,openrouter,ollama".into());
        let mut providers = Vec::new();
        let mut skipped = Vec::new();
        for raw in order.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let name = raw.strip_prefix("generic:").unwrap_or(raw).to_lowercase();
            let up: String = name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        c.to_ascii_uppercase()
                    } else {
                        '_'
                    }
                })
                .collect();
            let model =
                |default: &str| get(&format!("{up}_MODEL")).unwrap_or_else(|| default.into());
            let key = get(&format!("{up}_API_KEY"));
            let base = get(&format!("{up}_BASE_URL"));
            let p = match name.as_str() {
                "groq" => key.clone().map(|k| Provider {
                    name: name.clone(),
                    base_url: base.unwrap_or_else(|| "https://api.groq.com/openai/v1".into()),
                    api_key: Some(k),
                    model: model("llama-3.3-70b-versatile"),
                    use_proxy: true,
                }),
                "openrouter" => key.clone().map(|k| Provider {
                    name: name.clone(),
                    base_url: base.unwrap_or_else(|| "https://openrouter.ai/api/v1".into()),
                    api_key: Some(k),
                    model: model("meta-llama/llama-3.3-70b-instruct:free"),
                    use_proxy: true,
                }),
                "ollama" => get("OLLAMA_URL").map(|u| {
                    let u = u.trim_end_matches('/');
                    Provider {
                        name: name.clone(),
                        base_url: if u.ends_with("/v1") {
                            u.into()
                        } else {
                            format!("{u}/v1")
                        },
                        api_key: key.clone(),
                        model: model("llama3.1"),
                        use_proxy: false,
                    }
                }),
                _ => base.map(|b| Provider {
                    name: name.clone(),
                    base_url: b,
                    api_key: key.clone(),
                    model: model("default"),
                    use_proxy: true,
                }),
            };
            match p {
                Some(p) => providers.push(p),
                None => skipped.push(name),
            }
        }
        let num = |k: &str, d: u64| get(k).and_then(|v| v.parse().ok()).unwrap_or(d);
        let on =
            |k: &str| get(k).is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes" | "on"));
        Config {
            providers,
            skipped,
            proxy: get("SOTUN_LLM_PROXY"),
            timeout: Duration::from_secs(num("SOTUN_LLM_TIMEOUT_SECS", 20)),
            daily_cap: num("SOTUN_LLM_DAILY_CAP", 40) as u32,
            data_dir: PathBuf::from(get("SOTUN_LLM_DATA").unwrap_or_else(|| "llm-data".into())),
            sent_log: on("SOTUN_LLM_SENT_LOG"),
            disabled: on("SOTUN_LLM_DISABLED"),
        }
    }
}
