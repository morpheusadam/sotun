//! A module as a long-lived WebAssembly instance (ABI: exports `memory`, `sotun_alloc`,
//! `sotun_handle`; import `sotun_v1.log`). No WASI, fuel per call, capped memory.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use tokio::sync::watch;
use wasmtime::{
    Caller, Config, Engine, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder,
    TypedFunc,
};

use sotun_kernel::abi::{MAX_MESSAGE_BYTES, Message, Reply, Request};
use sotun_kernel::manifest::SandboxTier;
use sotun_kernel::module::{ExitStatus, Mid, ModuleInstance, ModuleStats, Signal};
use sotun_kernel::traits::{Sandbox, SpawnSpec};
use sotun_kernel::{Error, Result};

use crate::{down, spawn_failed, unsupported};

const FUEL_PER_CALL: u64 = 1_000_000_000;
const MAX_LOG_BYTES: usize = 4096;

pub struct WasmSandbox {
    engine: Engine,
}

impl WasmSandbox {
    pub fn new() -> Result<Self> {
        let mut c = Config::new();
        c.consume_fuel(true);
        // Interpreter: no machine code is generated (same default as sotun-wasm, D-M7P-04).
        c.target("pulley64")
            .map_err(|e| spawn_failed(e.to_string()))?;
        Ok(Self {
            engine: Engine::new(&c).map_err(|e| spawn_failed(e.to_string()))?,
        })
    }

    fn start(&self, spec: SpawnSpec) -> Result<Arc<dyn ModuleInstance>> {
        let file = spec
            .entry
            .module
            .as_deref()
            .ok_or_else(|| spawn_failed("entry.module is missing"))?;
        let bytes = std::fs::read(spec.code_dir.join(file))
            .map_err(|e| spawn_failed(format!("cannot read `{file}`: {e}")))?;
        let bad = |e: wasmtime::Error| spawn_failed(format!("`{file}`: {e:#}"));
        let module = Module::new(&self.engine, bytes).map_err(bad)?;
        let mut linker: Linker<StoreLimits> = Linker::new(&self.engine);
        let name = spec.name.clone();
        linker
            .func_wrap(
                "sotun_v1",
                "log",
                move |mut c: Caller<'_, StoreLimits>, level: i32, ptr: i32, len: i32| {
                    let Some(mem) = c.get_export("memory").and_then(|e| e.into_memory()) else {
                        return;
                    };
                    let len = (len as u32 as usize).min(MAX_LOG_BYTES);
                    let bytes = mem.data(&c).get(ptr as u32 as usize..);
                    if let Some(b) = bytes.and_then(|d| d.get(..len)) {
                        tracing::info!(module = %name, level, "{}", String::from_utf8_lossy(b));
                    }
                },
            )
            .map_err(bad)?;
        let limits = StoreLimitsBuilder::new()
            .memory_size((spec.resources.memory_mb as usize).saturating_mul(1024 * 1024))
            .instances(1)
            .trap_on_grow_failure(true)
            .build();
        let mut store = Store::new(&self.engine, limits);
        store.limiter(|l| l);
        store.set_fuel(FUEL_PER_CALL).map_err(bad)?;
        let inst = linker.instantiate(&mut store, &module).map_err(bad)?;
        let memory = inst
            .get_memory(&mut store, "memory")
            .ok_or_else(|| spawn_failed(format!("`{file}` does not export `memory`")))?;
        let alloc = inst
            .get_typed_func(&mut store, "sotun_alloc")
            .map_err(bad)?;
        let handle = inst
            .get_typed_func(&mut store, "sotun_handle")
            .map_err(bad)?;
        let (tx, exit) = watch::channel(None);
        Ok(Arc::new(Wasm {
            mid: spec.mid,
            guest: Arc::new(Mutex::new(Guest {
                store,
                memory,
                alloc,
                handle,
            })),
            dead: AtomicBool::new(false),
            calls: AtomicU64::new(0),
            tx,
            exit,
        }))
    }
}

impl Sandbox for WasmSandbox {
    fn tier(&self) -> SandboxTier {
        SandboxTier::Wasm
    }

    fn spawn(&self, spec: SpawnSpec) -> BoxFuture<'_, Result<Arc<dyn ModuleInstance>>> {
        async move { self.start(spec) }.boxed()
    }
}

struct Guest {
    store: Store<StoreLimits>,
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    handle: TypedFunc<(i32, i32), i64>,
}

impl Guest {
    fn run(&mut self, input: &[u8]) -> wasmtime::Result<Vec<u8>> {
        self.store.set_fuel(FUEL_PER_CALL)?;
        let ptr = self.alloc.call(&mut self.store, input.len() as i32)?;
        self.memory
            .write(&mut self.store, ptr as u32 as usize, input)?;
        let out = self
            .handle
            .call(&mut self.store, (ptr, input.len() as i32))? as u64;
        let (at, len) = ((out >> 32) as usize, (out & 0xffff_ffff) as usize);
        if len > MAX_MESSAGE_BYTES {
            return Err(wasmtime::Error::msg("reply over 1 MiB"));
        }
        self.memory
            .data(&self.store)
            .get(at..)
            .and_then(|d| d.get(..len))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| wasmtime::Error::msg("reply outside the module memory"))
    }
}

struct Wasm {
    mid: Mid,
    guest: Arc<Mutex<Guest>>,
    dead: AtomicBool,
    calls: AtomicU64,
    tx: watch::Sender<Option<ExitStatus>>,
    exit: watch::Receiver<Option<ExitStatus>>,
}

impl Wasm {
    fn stop(&self, clean: bool, detail: &str) {
        self.dead.store(true, Ordering::SeqCst);
        let _ = self.tx.send(Some(ExitStatus {
            clean,
            detail: detail.into(),
        }));
    }
}

impl ModuleInstance for Wasm {
    fn mid(&self) -> Mid {
        self.mid
    }

    fn call(&self, req: Request, timeout: Duration) -> BoxFuture<'_, Result<Reply>> {
        async move {
            if self.dead.load(Ordering::SeqCst) {
                return Err(down("the wasm instance is stopped"));
            }
            self.calls.fetch_add(1, Ordering::Relaxed);
            let id = req.id;
            let input = serde_json::to_vec(&Message::Req(req))
                .map_err(|e| Error::new(500, "kernel.abi").detail(e.to_string()))?;
            if input.len() > MAX_MESSAGE_BYTES {
                return Err(Error::new(413, "kernel.message_too_large").detail("over 1 MiB"));
            }
            let guest = self.guest.clone();
            // Fuel ends a runaway guest even after the caller gave up on it.
            let job = tokio::task::spawn_blocking(move || {
                guest.lock().unwrap_or_else(|e| e.into_inner()).run(&input)
            });
            let out = match tokio::time::timeout(timeout, job).await {
                Err(_) => {
                    return Err(Error::new(504, "kernel.module_timeout")
                        .detail("the module did not answer in time"));
                }
                Ok(Err(e)) => {
                    self.stop(false, &e.to_string());
                    return Err(down("the wasm call crashed"));
                }
                Ok(Ok(Err(e))) => {
                    // A trap can leave guest state half written: never reuse the instance.
                    self.stop(false, &format!("{e:#}"));
                    return Err(down(format!("the module trapped: {e:#}")));
                }
                Ok(Ok(Ok(out))) => out,
            };
            match serde_json::from_slice::<Message>(&out) {
                Ok(Message::Res(mut r)) => {
                    r.id = id;
                    Ok(r)
                }
                _ => Err(Error::new(502, "kernel.abi").detail("the module did not return a reply")),
            }
        }
        .boxed()
    }

    fn signal(&self, s: Signal) -> BoxFuture<'_, Result<()>> {
        async move {
            match s {
                Signal::Term => self.stop(true, "stopped"),
                Signal::Kill => self.stop(false, "killed"),
                Signal::Hup => {}
                Signal::Stop | Signal::Cont => return Err(unsupported(s)),
            }
            Ok(())
        }
        .boxed()
    }

    fn wait(&self) -> BoxFuture<'_, ExitStatus> {
        let mut exit = self.exit.clone();
        async move {
            let seen = exit
                .wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|v| v.clone());
            seen.unwrap_or(ExitStatus {
                clean: false,
                detail: "lost".into(),
            })
        }
        .boxed()
    }

    fn stats(&self) -> ModuleStats {
        ModuleStats {
            calls: self.calls.load(Ordering::Relaxed),
            ..Default::default()
        }
    }
}
