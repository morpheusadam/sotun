//! The wasmtime-backed runtime (feature `runtime`).

use std::sync::Arc;

use serde_json::{Map, Value};
use wasmtime::{
    Caller, Config, Engine, ExternType, InstancePre, Linker, Memory, Module as WasmModule, Store,
    StoreLimits, StoreLimitsBuilder, Trap, ValType,
};

use crate::*;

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
