//! # sotun-wasm
//!
//! A sandboxed WebAssembly runtime for plugin hooks, built on wasmtime. This crate knows nothing
//! about models or the database: the engine hands it a [`HookInput`] (a record as JSON, a context
//! object, what the hook may write and read) and gets back a [`HookOutput`] (the fields the hook
//! set, the errors it raised). The contract between the guest module and the host is ABI v1; the
//! full text is `docs/plugins.md`.
//!
//! Safety properties, all enforced here and covered by `tests/runtime.rs`:
//!
//! * **No ambient authority.** A module may import only the five functions of [`IMPORT_MODULE`]
//!   (`get_field`, `set_field`, `read_record`, `error`, `context`). There is no clock, file,
//!   network, random or environment access; an unknown import is rejected when the module loads.
//! * **Fuel.** Every call starts with [`Limits::fuel`] units; running out traps the call.
//! * **Time.** [`Limits::timeout`] bounds the wall time of one call, including time spent waiting in
//!   a host function. The guest yields to the executor every few thousand fuel units, so the timer
//!   can fire even inside a tight loop.
//! * **Memory.** Linear memory is capped at [`Limits::memory_bytes`]; growing past it traps.
//! * **Fresh instance per call.** Nothing leaks from one hook call to the next.
//!
//! By default modules run on wasmtime's Pulley interpreter ([`Backend::Interpreter`]): no machine
//! code is generated, so the server keeps `MemoryDenyWriteExecute=yes` (D-M7P-04). The JIT is
//! available as [`Backend::Native`] when speed matters more than that systemd hardening.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Map, Value};

/// Version of the guest/host contract implemented here.
pub const ABI_VERSION: u32 = 1;
/// The import module name every host function lives in.
pub const IMPORT_MODULE: &str = "sotun";
/// Hook entry points are `() -> i32`: 0 means "carry on", anything else aborts the write.
pub const MEMORY_EXPORT: &str = "memory";

/// Return codes of the host functions (negative numbers; non-negative is a length or 0).
pub mod rc {
    /// The field or record does not exist.
    pub const MISSING: i32 = -1;
    /// The module is not allowed to do that (field not in `writes`, model not in `reads`, ...).
    pub const DENIED: i32 = -2;
    /// A pointer or length is outside the module's memory, or a string is not UTF-8.
    pub const BAD_ARGS: i32 = -3;
    /// A value passed to `set_field` is not valid JSON.
    pub const BAD_JSON: i32 = -4;
    /// A per-call budget is used up (too many reads, too many errors, value too large).
    pub const LIMIT: i32 = -5;
}

/// Hard ceilings the app definition may not exceed (checked by the model validator).
pub const MAX_FUEL: u64 = 1_000_000_000;
pub const MAX_TIMEOUT_MS: u64 = 5_000;
pub const MAX_MEMORY_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_READS: u32 = 100;
/// Largest JSON value a module may pass to `set_field`.
pub const MAX_VALUE_BYTES: usize = 64 * 1024;
/// Most errors one call may raise.
pub const MAX_ERRORS: usize = 16;
/// Fuel units between two yields to the async executor (where the timeout can fire).
#[cfg(feature = "runtime")]
const YIELD_INTERVAL: u64 = 10_000;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the module does not compile: {0}")]
    Compile(String),
    #[error("the module imports `{module}.{name}`, which the host does not provide")]
    BadImport { module: String, name: String },
    #[error("the module does not export `{0}`")]
    MissingExport(String),
    #[error("export `{0}` must be a function `() -> i32`")]
    BadExport(String),
    #[error("runtime setup failed: {0}")]
    Setup(String),
}

/// Why one hook call did not finish.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Failure {
    #[error("the plugin used all of its fuel")]
    OutOfFuel,
    #[error("the plugin ran longer than its time limit")]
    Timeout,
    #[error("the plugin trapped: {0}")]
    Trap(String),
}

/// What runs the guest code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Backend {
    /// Pulley interpreter: no JIT, so `MemoryDenyWriteExecute=yes` stays valid. The default.
    #[default]
    Interpreter,
    /// Cranelift JIT: several times faster, needs writable+executable memory.
    Native,
}

impl std::str::FromStr for Backend {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "interpreter" | "pulley" => Ok(Self::Interpreter),
            "native" | "jit" => Ok(Self::Native),
            other => Err(format!(
                "unknown wasm backend `{other}` (use `interpreter` or `native`)"
            )),
        }
    }
}

/// Budgets of one hook call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Fuel units (roughly one per executed instruction).
    pub fuel: u64,
    /// Wall-clock limit of the whole call.
    pub timeout: Duration,
    /// Cap of the module's linear memory, in bytes.
    pub memory_bytes: usize,
    /// How many `read_record` calls one hook call may make.
    pub max_reads: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            fuel: 10_000_000,
            timeout: Duration::from_millis(250),
            memory_bytes: 16 * 1024 * 1024,
            max_reads: 8,
        }
    }
}

/// Result of a `read_record` host call.
pub enum ReadResult {
    Found(Value),
    NotFound,
    /// The caller of the write may not read that record.
    Denied,
}

/// How the engine lets a plugin read other records. It must apply the caller's own access rules.
pub trait RecordReader: Send + Sync {
    fn read<'a>(&'a self, model: &'a str, id: &'a str) -> BoxFuture<'a, ReadResult>;
}

/// What one hook call gets to see and do.
pub struct HookInput {
    /// Returned by `context()` as JSON: app, model, op, phase, user, ...
    pub context: Value,
    /// The record as the hook sees it, by field name (`get_field`).
    pub record: Map<String, Value>,
    /// Fields `set_field` may write; `None` turns `set_field` off (after hooks).
    pub writable: Option<Vec<String>>,
    /// Models `read_record` may read; empty turns it off.
    pub readable_models: Vec<String>,
    pub reader: Option<Arc<dyn RecordReader>>,
}

/// One error a module raised through `error()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookError {
    /// Field name, or empty for "the whole record".
    pub field: String,
    pub code: String,
    /// May be empty: the engine then looks the code up in the plugin's `errors:` catalogue.
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct HookOutput {
    /// What the entry function returned.
    pub status: i32,
    /// Fields set with `set_field`, last write wins.
    pub patch: Map<String, Value>,
    pub errors: Vec<HookError>,
    pub fuel_used: u64,
}

impl HookOutput {
    /// A before hook rejects the write when it raised an error or returned non-zero.
    pub fn aborted(&self) -> bool {
        self.status != 0 || !self.errors.is_empty()
    }
}

// The wasmtime-backed runtime is behind the `runtime` feature (D-PERF-2): apps without plugins
// skip compiling wasmtime and cranelift. Without it, `Runtime::new` fails, so a server asked to
// load plugins refuses to boot (`plugin.runtime_unavailable`) instead of skipping their hooks.
#[cfg(feature = "runtime")]
mod engine;
#[cfg(feature = "runtime")]
pub use engine::{Plugin, Runtime};

#[cfg(not(feature = "runtime"))]
mod stub;
#[cfg(not(feature = "runtime"))]
pub use stub::{Plugin, Runtime};
