//! # sotun-llm
//!
//! LLM task layer. An app drops `llm/<task>.yaml` files; each is a capability `<app>.llm.<task>`.
//! "AI proposes, code disposes": every answer is checked against `output_schema` and a
//! number-match guard, retried once, moved to the next provider, and finally replaced by
//! `fallback_output`, so a caller never sees a provider error.
//!
//! - [`Llm::load`] + [`Llm::run`]: the engine (cache, usage rows, daily cap, kill switch, sent log).
//! - [`http::router`]: `POST /llm/{task}` always answers 200 with a `source` flag.
//! - [`check_dir`]: the privacy guard; a `sensitive: true` input (or a bind to a sensitive field) is an error.
//!   Run it as `sotun-llm check <llm-dir> [--sensitive entity.field]...` from CI or `sotun check`.

pub mod config;
pub mod engine;
pub mod error;
pub mod http;
pub mod schema;
pub mod store;
pub mod task;
mod tls;

use std::collections::BTreeSet;
use std::path::Path;

pub use config::Config;
pub use engine::{Llm, Outcome, Source};
pub use error::{LlmError, Result};
pub use task::Task;

/// Check every task file in `dir`; returns all problems (empty = ok).
pub fn check_dir(dir: &Path, sensitive_binds: &BTreeSet<String>) -> Result<Vec<String>> {
    Ok(task::load_dir(dir)?
        .iter()
        .flat_map(|t| t.check(sensitive_binds))
        .collect())
}
