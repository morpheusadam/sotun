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
use wasmtime::{
    Caller, Config, Engine, ExternType, InstancePre, Linker, Memory, Module as WasmModule, Store,
    StoreLimits, StoreLimitsBuilder, Trap, ValType,
};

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

struct State {
    limits: StoreLimits,
    record: Map<String, Value>,
    patch: Map<String, Value>,
    errors: Vec<HookError>,
    context: Vec<u8>,
    writable: Option<Vec<String>>,
    readable_models: Vec<String>,
    reader: Option<Arc<dyn RecordReader>>,
    reads_left: u32,
}

/// The wasmtime engine, shared by every compiled plugin.
#[derive(Clone)]
pub struct Runtime {
    engine: Engine,
    backend: Backend,
}

impl Runtime {
    pub fn new(backend: Backend) -> Result<Self, Error> {
        let mut c = Config::new();
        c.consume_fuel(true);
        // same results on every machine: no NaN bit-pattern differences
        c.cranelift_nan_canonicalization(true);
        c.max_wasm_stack(512 * 1024);
        if backend == Backend::Interpreter {
            c.target("pulley64")
                .map_err(|e| Error::Setup(format!("pulley target: {e}")))?;
        }
        let engine = Engine::new(&c).map_err(|e| Error::Setup(e.to_string()))?;
        Ok(Self { engine, backend })
    }

    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// Compile `bytes` (a `.wasm` binary, or WAT text) and check it against ABI v1: every import
    /// must be a host function, `memory` must be exported, and each of `entries` must be an
    /// exported `() -> i32` function.
    pub fn compile(&self, bytes: &[u8], entries: &[&str]) -> Result<Plugin, Error> {
        let module = WasmModule::new(&self.engine, bytes)
            .map_err(|e| Error::Compile(first_line(&e.to_string())))?;
        for imp in module.imports() {
            if imp.module() != IMPORT_MODULE || !matches!(imp.ty(), ExternType::Func(_)) {
                return Err(Error::BadImport {
                    module: imp.module().to_string(),
                    name: imp.name().to_string(),
                });
            }
        }
        match module.get_export(MEMORY_EXPORT) {
            Some(ExternType::Memory(_)) => {}
            _ => return Err(Error::MissingExport(MEMORY_EXPORT.to_string())),
        }
        for e in entries {
            match module.get_export(e) {
                None => return Err(Error::MissingExport((*e).to_string())),
                Some(ExternType::Func(f))
                    if f.params().len() == 0
                        && f.results().len() == 1
                        && matches!(f.results().next(), Some(ValType::I32)) => {}
                Some(_) => return Err(Error::BadExport((*e).to_string())),
            }
        }
        let mut linker = Linker::new(&self.engine);
        host_functions(&mut linker).map_err(|e| Error::Setup(e.to_string()))?;
        let pre = linker
            .instantiate_pre(&module)
            .map_err(|e| match unknown_import(&module) {
                Some((m, n)) => Error::BadImport { module: m, name: n },
                None => Error::Compile(first_line(&e.to_string())),
            })?;
        Ok(Plugin {
            engine: self.engine.clone(),
            pre,
        })
    }
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or(s).trim().to_string()
}

/// The first import the host does not define (for a readable error).
fn unknown_import(module: &WasmModule) -> Option<(String, String)> {
    const KNOWN: [&str; 5] = ["get_field", "set_field", "read_record", "error", "context"];
    module
        .imports()
        .find(|i| i.module() != IMPORT_MODULE || !KNOWN.contains(&i.name()))
        .map(|i| (i.module().to_string(), i.name().to_string()))
}

/// A compiled and linked module, ready to run hooks. Cheap to share (`Arc<Plugin>`).
pub struct Plugin {
    engine: Engine,
    pre: InstancePre<State>,
}

impl Plugin {
    /// Run the exported function `entry` once on a fresh instance.
    pub async fn call(
        &self,
        entry: &str,
        limits: &Limits,
        input: HookInput,
    ) -> Result<HookOutput, Failure> {
        let context = serde_json::to_vec(&input.context).unwrap_or_default();
        let state = State {
            limits: StoreLimitsBuilder::new()
                .memory_size(limits.memory_bytes)
                .instances(1)
                .memories(1)
                .tables(4)
                .table_elements(10_000)
                .trap_on_grow_failure(true)
                .build(),
            record: input.record,
            patch: Map::new(),
            errors: Vec::new(),
            context,
            writable: input.writable,
            readable_models: input.readable_models,
            reader: input.reader,
            reads_left: limits.max_reads,
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|s| &mut s.limits);
        store
            .set_fuel(limits.fuel)
            .map_err(|e| Failure::Trap(e.to_string()))?;
        store
            .fuel_async_yield_interval(Some(YIELD_INTERVAL))
            .map_err(|e| Failure::Trap(e.to_string()))?;

        let run = async {
            let inst = self.pre.instantiate_async(&mut store).await?;
            let f = inst.get_typed_func::<(), i32>(&mut store, entry)?;
            f.call_async(&mut store, ()).await
        };
        let status = match tokio::time::timeout(limits.timeout, run).await {
            Err(_) => return Err(Failure::Timeout),
            Ok(Err(e)) => return Err(classify(&e)),
            Ok(Ok(s)) => s,
        };
        let fuel_used = limits.fuel.saturating_sub(store.get_fuel().unwrap_or(0));
        let st = store.into_data();
        Ok(HookOutput {
            status,
            patch: st.patch,
            errors: st.errors,
            fuel_used,
        })
    }
}

fn classify(e: &wasmtime::Error) -> Failure {
    match e.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) => Failure::OutOfFuel,
        _ => Failure::Trap(first_line(&e.to_string())),
    }
}

// ---------------------------------------------------------------- host functions

fn memory(c: &mut Caller<'_, State>) -> Option<Memory> {
    c.get_export(MEMORY_EXPORT)?.into_memory()
}

fn bytes_at(c: &mut Caller<'_, State>, ptr: i32, len: i32) -> Option<Vec<u8>> {
    if ptr < 0 || len < 0 {
        return None;
    }
    let mem = memory(c)?;
    let (p, l) = (ptr as usize, len as usize);
    mem.data(&*c).get(p..p.checked_add(l)?).map(<[u8]>::to_vec)
}

fn str_at(c: &mut Caller<'_, State>, ptr: i32, len: i32) -> Option<String> {
    String::from_utf8(bytes_at(c, ptr, len)?).ok()
}

/// snprintf-style output: the value's length is returned; the bytes are copied only when they fit.
fn put(c: &mut Caller<'_, State>, ptr: i32, cap: i32, bytes: &[u8]) -> i32 {
    let Ok(n) = i32::try_from(bytes.len()) else {
        return rc::LIMIT;
    };
    if n <= cap.max(0) {
        let Some(mem) = memory(c) else {
            return rc::BAD_ARGS;
        };
        if ptr < 0 || mem.write(&mut *c, ptr as usize, bytes).is_err() {
            return rc::BAD_ARGS;
        }
    }
    n
}

fn host_functions(l: &mut Linker<State>) -> wasmtime::Result<()> {
    l.func_wrap(
        IMPORT_MODULE,
        "get_field",
        |mut c: Caller<'_, State>, np: i32, nl: i32, op: i32, oc: i32| -> i32 {
            let Some(name) = str_at(&mut c, np, nl) else {
                return rc::BAD_ARGS;
            };
            let Some(v) = c.data().record.get(&name) else {
                return rc::MISSING;
            };
            let json = serde_json::to_vec(v).unwrap_or_default();
            put(&mut c, op, oc, &json)
        },
    )?;
    l.func_wrap(
        IMPORT_MODULE,
        "set_field",
        |mut c: Caller<'_, State>, np: i32, nl: i32, vp: i32, vl: i32| -> i32 {
            let Some(name) = str_at(&mut c, np, nl) else {
                return rc::BAD_ARGS;
            };
            let allowed = c
                .data()
                .writable
                .as_ref()
                .is_some_and(|w| w.contains(&name));
            if !allowed {
                return rc::DENIED;
            }
            if usize::try_from(vl).is_ok_and(|n| n > MAX_VALUE_BYTES) {
                return rc::LIMIT;
            }
            let Some(raw) = bytes_at(&mut c, vp, vl) else {
                return rc::BAD_ARGS;
            };
            let Ok(v) = serde_json::from_slice::<Value>(&raw) else {
                return rc::BAD_JSON;
            };
            let st = c.data_mut();
            st.record.insert(name.clone(), v.clone());
            st.patch.insert(name, v);
            0
        },
    )?;
    l.func_wrap(
        IMPORT_MODULE,
        "error",
        |mut c: Caller<'_, State>, fp: i32, fl: i32, cp: i32, cl: i32, mp: i32, ml: i32| -> i32 {
            if c.data().errors.len() >= MAX_ERRORS {
                return rc::LIMIT;
            }
            if fl > 128 || cl > 64 || ml > 500 {
                return rc::LIMIT;
            }
            let (Some(field), Some(code), Some(message)) = (
                str_at(&mut c, fp, fl),
                str_at(&mut c, cp, cl),
                str_at(&mut c, mp, ml),
            ) else {
                return rc::BAD_ARGS;
            };
            if code.is_empty()
                || !code
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
            {
                return rc::BAD_ARGS;
            }
            c.data_mut().errors.push(HookError {
                field,
                code,
                message,
            });
            0
        },
    )?;
    l.func_wrap(
        IMPORT_MODULE,
        "context",
        |mut c: Caller<'_, State>, op: i32, oc: i32| -> i32 {
            let json = c.data().context.clone();
            put(&mut c, op, oc, &json)
        },
    )?;
    l.func_wrap_async(
        IMPORT_MODULE,
        "read_record",
        |mut c: Caller<'_, State>, (mp, ml, ip, il, op, oc): (i32, i32, i32, i32, i32, i32)| {
            Box::new(async move {
                let (Some(model), Some(id)) = (str_at(&mut c, mp, ml), str_at(&mut c, ip, il))
                else {
                    return rc::BAD_ARGS;
                };
                let st = c.data_mut();
                if st.reads_left == 0 {
                    return rc::LIMIT;
                }
                st.reads_left -= 1;
                let Some(reader) = st.reader.clone() else {
                    return rc::DENIED;
                };
                if !st.readable_models.contains(&model) {
                    return rc::DENIED;
                }
                match reader.read(&model, &id).await {
                    ReadResult::Found(v) => {
                        let json = serde_json::to_vec(&v).unwrap_or_default();
                        put(&mut c, op, oc, &json)
                    }
                    ReadResult::NotFound => rc::MISSING,
                    ReadResult::Denied => rc::DENIED,
                }
            })
        },
    )?;
    Ok(())
}
