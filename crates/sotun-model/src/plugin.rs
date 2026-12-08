//! WASM plugin definitions (M8): `plugins/<key>.yaml`. A plugin is one sandboxed WebAssembly
//! module plus the hooks it serves. The module runs in `sotun-wasm`; this file is plain data, the
//! checks live in `validate_plugins.rs` and the module bytes are read by the loader.
//!
//! ```yaml
//! title: { en: Order guard }
//! module: order_guard.wasm          # or .wat; relative to the plugins/ folder
//! abi: 1
//! on_failure: abort                 # abort (default) | skip
//! limits: { fuel: 5000000, timeout_ms: 100, memory_mb: 8, max_reads: 4 }
//! reads: [product]                  # models the guest may read with `read_record`
//! errors:                           # catalogue of the error codes the guest may raise
//!   plugin.qty_too_big: { en: Quantity is too big, fa: تعداد بیش از حد است }
//! hooks:
//!   - { model: order_line, on: create, phase: before, run: check_qty, writes: [note] }
//!   - { model: order, on: place, phase: after, run: audit }
//! ```

use std::sync::Arc;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::types::I18n;

/// The only ABI version the engine speaks (see `docs/plugins.md`).
pub const PLUGIN_ABI: u32 = 1;
/// Hard ceilings of the limits a definition may ask for (the same numbers as `sotun-wasm`).
pub const MAX_FUEL: u64 = 1_000_000_000;
pub const MAX_TIMEOUT_MS: u64 = 5_000;
pub const MAX_MEMORY_MB: u64 = 256;
pub const MAX_READS: u32 = 100;
/// Defaults when `limits` leaves a value out.
pub const DEFAULT_FUEL: u64 = 10_000_000;
pub const DEFAULT_TIMEOUT_MS: u64 = 250;
pub const DEFAULT_MEMORY_MB: u64 = 16;
pub const DEFAULT_READS: u32 = 8;
/// Largest module file the loader reads.
pub const MAX_MODULE_BYTES: u64 = 8 * 1024 * 1024;
/// Most hooks one plugin may declare.
pub const MAX_HOOKS: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginDef {
    #[serde(default)]
    pub title: Option<I18n>,
    /// `<name>.wasm` or `<name>.wat`, relative to the app's `plugins/` folder.
    pub module: String,
    #[serde(default = "default_abi")]
    pub abi: u32,
    #[serde(default)]
    pub on_failure: OnFailure,
    #[serde(default)]
    pub limits: PluginLimits,
    /// Models of this app the guest may read with `read_record` (still checked against the
    /// caller's own access).
    #[serde(default)]
    pub reads: Vec<String>,
    /// Error codes the guest may raise, with their translations.
    #[serde(default)]
    pub errors: IndexMap<String, I18n>,
    pub hooks: Vec<HookDef>,
    /// The module (binary or text) as read by the loader; never serialised.
    #[serde(skip)]
    pub wasm: Option<Arc<Vec<u8>>>,
}

fn default_abi() -> u32 {
    PLUGIN_ABI
}

/// What a trap, a fuel or time overrun, or a bad module state does to the write that runs a
/// `before` hook. `after` hooks never abort anything (the write has already happened).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnFailure {
    /// Refuse the write with `500 plugin.failed` (fail closed). The default.
    #[default]
    Abort,
    /// Log it and carry on as if the hook had not run.
    Skip,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginLimits {
    #[serde(default)]
    pub fuel: Option<u64>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub memory_mb: Option<u64>,
    #[serde(default)]
    pub max_reads: Option<u32>,
}

impl PluginLimits {
    pub fn fuel(&self) -> u64 {
        self.fuel.unwrap_or(DEFAULT_FUEL)
    }
    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS)
    }
    pub fn memory_mb(&self) -> u64 {
        self.memory_mb.unwrap_or(DEFAULT_MEMORY_MB)
    }
    pub fn max_reads(&self) -> u32 {
        self.max_reads.unwrap_or(DEFAULT_READS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Before the store write: may set fields and refuse the write.
    Before,
    /// After the write committed: may only observe.
    After,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Before => "before",
            Phase::After => "after",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HookDef {
    /// Model key in the same app.
    pub model: String,
    /// `create`, `update`, `delete`, `restore`, or a workflow transition of the model.
    pub on: String,
    pub phase: Phase,
    /// Name of the exported function (`() -> i32`).
    pub run: String,
    /// Fields a `before` hook may set with `set_field` (stored, non-computed fields of `model`).
    #[serde(default)]
    pub writes: Vec<String>,
}
