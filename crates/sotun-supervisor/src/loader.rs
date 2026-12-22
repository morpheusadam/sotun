//! `insmod`, `rmmod` and reload.
//!
//! Code runs from the folder it is loaded from (copying into the state directory is the install
//! step of a later phase). The state directory holds `modules.lock` (next MID) and module data.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sotun_kernel::abi::{Reply, Request};
use sotun_kernel::manifest::RestartKind;
use sotun_kernel::module::{ExitStatus, Mid, ModuleInstance, ModuleState, Signal};
use sotun_kernel::traits::{Sandbox, SpawnSpec};
use sotun_kernel::{CapKind, CapabilityDescriptor, Ctx, Error, HandlerFn, Kernel, Result, handler};
use sotun_sandbox::{ProcessSandbox, WasmSandbox};
use tokio::sync::Mutex;

use crate::manifest::{self, Checked};
use crate::resilience::{BreakerState, Guard, GuardConfig};

const GRACE: Duration = Duration::from_secs(5);
const INIT_TIMEOUT: Duration = Duration::from_secs(10);

/// The instance a module's handlers talk to; reload swaps it.
type Slot = Arc<RwLock<Arc<dyn ModuleInstance>>>;

struct Loaded {
    dir: PathBuf,
    checked: Checked,
    state: ModuleState,
    slot: Slot,
    guard: Arc<Guard>,
    /// Bumped on every new instance (reload, restart): a watcher of an old one does nothing.
    generation: u64,
    restarts: u32,
    history: Vec<std::time::Instant>,
    last_exit: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModuleInfo {
    pub mid: Mid,
    pub name: String,
    pub version: String,
    pub state: ModuleState,
    pub dir: PathBuf,
    pub restarts: u32,
    pub last_exit: Option<String>,
}

/// One row of [`Loader::health`] (`/healthz` style: `ready` is what a load balancer reads).
#[derive(Debug, Clone, Serialize)]
pub struct ModuleHealth {
    pub mid: Mid,
    pub name: String,
    pub state: ModuleState,
    pub breaker: BreakerState,
    pub in_flight: usize,
    pub ready: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Lock {
    next_mid: u64,
}

pub struct Loader {
    kernel: Kernel,
    state_dir: PathBuf,
    sandboxes: Vec<Arc<dyn Sandbox>>,
    modules: Mutex<BTreeMap<Mid, Loaded>>,
    me: Weak<Loader>,
}

mod init;

fn io(what: &str, e: std::io::Error) -> Error {
    Error::new(500, "kernel.state_dir").detail(format!("{what}: {e}"))
}

fn conflict(code: &'static str, detail: String) -> Error {
    Error::new(409, code).detail(detail)
}

fn unknown(mid: Mid) -> Error {
    Error::new(404, "kernel.unknown_module").detail(format!("no module {mid}"))
}

fn current(slot: &Slot) -> Arc<dyn ModuleInstance> {
    slot.read().unwrap_or_else(|e| e.into_inner()).clone()
}

fn request(method: &str, ctx: Value, params: Value) -> Request {
    Request {
        id: 1,
        method: method.into(),
        ctx,
        params,
    }
}

fn into_result(r: Reply) -> Result<Value> {
    if r.ok {
        return Ok(r.result);
    }
    // A module cannot forge kernel or auth error codes: everything it says is `module.error`.
    let detail = r
        .error
        .map(|e| format!("{}: {}", e.code, e.message))
        .unwrap_or_default();
    Err(Error::new(422, "module.error").detail(detail))
}

fn capabilities(
    checked: &Checked,
    slot: &Slot,
    guard: &Arc<Guard>,
) -> Vec<(CapabilityDescriptor, HandlerFn)> {
    let timeout = Duration::from_millis(checked.manifest.resources.call_timeout_ms);
    checked
        .manifest
        .capabilities
        .iter()
        .zip(&checked.schemas)
        .map(|(c, schema)| {
            let title = c.title.as_deref().unwrap_or(&c.id);
            let mut d = CapabilityDescriptor::command(&c.id, title, c.tier, schema.clone())
                .describe(&c.description);
            d.kind = c.kind;
            d.idempotent = c.idempotent || c.kind == CapKind::Query;
            d.expose = c.expose.clone();
            let (slot, id, guard) = (slot.clone(), c.id.clone(), guard.clone());
            let idempotent = d.idempotent;
            let h = handler(move |ctx: Ctx, input: Value| {
                let (slot, id, guard) = (slot.clone(), id.clone(), guard.clone());
                async move {
                    // One id follows the request from the door through jobs into the module.
                    let meta = json!({
                        "tenant": ctx.principal.tenant_id,
                        "request_id": ctx.request_id,
                        "correlation_id": ctx.request_id,
                    });
                    guard
                        .run(idempotent, || {
                            // Read the slot per attempt: a reload may have swapped the instance.
                            let instance = current(&slot);
                            let req = request(&id, meta.clone(), input.clone());
                            async move { into_result(instance.call(req, timeout).await?) }
                        })
                        .await
                }
            });
            (d, h)
        })
        .collect()
}

async fn stop(instance: Arc<dyn ModuleInstance>) {
    if let Err(e) = instance.signal(Signal::Term).await {
        tracing::warn!(mid = %instance.mid(), "stop: {}", e.code);
    }
    if tokio::time::timeout(GRACE, instance.wait()).await.is_err() {
        let _ = instance.signal(Signal::Kill).await;
        instance.wait().await;
    }
}

fn check_deps(modules: &BTreeMap<Mid, Loaded>, checked: &Checked) -> Result<()> {
    for d in &checked.manifest.deps {
        let req = semver::VersionReq::parse(&d.version).unwrap_or(semver::VersionReq::STAR);
        let found = modules
            .values()
            .find(|m| m.checked.manifest.name == d.name && m.state == ModuleState::Running);
        match found {
            Some(m) if req.matches(&m.checked.version) => {}
            Some(m) => {
                return Err(conflict(
                    "kernel.dependency_version",
                    format!(
                        "needs {} {}, loaded is {}",
                        d.name, d.version, m.checked.version
                    ),
                ));
            }
            None => {
                return Err(conflict(
                    "kernel.dependency_missing",
                    format!("needs {} {}, which is not loaded", d.name, d.version),
                ));
            }
        }
    }
    Ok(())
}

impl Loader {
    /// A loader with the process and wasm tiers.
    pub fn new(kernel: Kernel, state_dir: impl Into<PathBuf>) -> Result<Arc<Self>> {
        let state_dir = state_dir.into();
        let sandboxes: Vec<Arc<dyn Sandbox>> =
            vec![Arc::new(ProcessSandbox), Arc::new(WasmSandbox::new()?)];
        Ok(Arc::new_cyclic(|me| Self {
            kernel,
            state_dir,
            sandboxes,
            modules: Mutex::default(),
            me: me.clone(),
        }))
    }

    pub async fn list(&self) -> Vec<ModuleInfo> {
        let modules = self.modules.lock().await;
        modules
            .iter()
            .map(|(mid, m)| ModuleInfo {
                mid: *mid,
                name: m.checked.manifest.name.clone(),
                version: m.checked.manifest.version.clone(),
                state: m.state,
                dir: m.dir.clone(),
                restarts: m.restarts,
                last_exit: m.last_exit.clone(),
            })
            .collect()
    }

    /// Readiness of every module: running and not refused by its circuit breaker.
    pub async fn health(&self) -> Vec<ModuleHealth> {
        let modules = self.modules.lock().await;
        modules
            .iter()
            .map(|(mid, m)| {
                let breaker = m.guard.state();
                ModuleHealth {
                    mid: *mid,
                    name: m.checked.manifest.name.clone(),
                    state: m.state,
                    breaker,
                    in_flight: m.guard.in_flight(),
                    ready: m.state == ModuleState::Running && breaker != BreakerState::Open,
                }
            })
            .collect()
    }

    fn next_mid(&self) -> Result<Mid> {
        std::fs::create_dir_all(&self.state_dir).map_err(|e| io("create", e))?;
        let path = self.state_dir.join("modules.lock");
        let mut lock: Lock = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| {
                Error::new(500, "kernel.state_dir").detail(format!("modules.lock: {e}"))
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Lock::default(),
            Err(e) => return Err(io("modules.lock", e)),
        };
        // MID 0 is reserved for built-ins.
        let mid = Mid(lock.next_mid.max(1));
        lock.next_mid = mid.0 + 1;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec(&lock).unwrap_or_default())
            .and_then(|()| std::fs::rename(&tmp, &path))
            .map_err(|e| io("modules.lock", e))?;
        Ok(mid)
    }

    /// Spawn the module and wait for a good answer to `module.init`.
    async fn start(
        &self,
        mid: Mid,
        dir: &Path,
        checked: &Checked,
    ) -> Result<Arc<dyn ModuleInstance>> {
        let m = &checked.manifest;
        let sandbox = self
            .sandboxes
            .iter()
            .find(|s| s.tier() == m.tier)
            .ok_or_else(|| {
                Error::new(501, "kernel.tier_unavailable").detail(format!("{:?}", m.tier))
            })?;
        let data_dir = self.state_dir.join(&m.name).join("data");
        std::fs::create_dir_all(&data_dir).map_err(|e| io("data dir", e))?;
        let instance = sandbox
            .spawn(SpawnSpec {
                mid,
                name: m.name.clone(),
                code_dir: dir.to_path_buf(),
                data_dir,
                entry: m.entry.clone(),
                resources: m.resources.clone(),
            })
            .await?;
        let init = instance
            .call(request("module.init", json!({}), json!({})), INIT_TIMEOUT)
            .await
            .and_then(into_result);
        match init {
            Ok(_) => Ok(instance),
            Err(e) => {
                let _ = instance.signal(Signal::Kill).await;
                let why = e.detail.unwrap_or(e.code);
                Err(Error::new(500, "kernel.init_failed").detail(format!("`{}`: {why}", m.name)))
            }
        }
    }

    /// Load the module in `dir`. On any failure nothing stays registered or running.
    pub async fn load(&self, dir: impl AsRef<Path>) -> Result<Mid> {
        let dir = dir
            .as_ref()
            .canonicalize()
            .map_err(|e| io("module folder", e))?;
        let checked = manifest::read(&dir)?;
        let name = checked.manifest.name.clone();
        let mut modules = self.modules.lock().await;
        if modules.values().any(|m| m.checked.manifest.name == name) {
            return Err(conflict(
                "kernel.module_loaded",
                format!("`{name}` is already loaded"),
            ));
        }
        check_deps(&modules, &checked)?;
        let mid = self.next_mid()?;
        let instance = self.start(mid, &dir, &checked).await?;
        let slot: Slot = Arc::new(RwLock::new(instance.clone()));
        let guard = Arc::new(Guard::new(GuardConfig::default()));
        if let Err(e) = self
            .kernel
            .set_module(&name, capabilities(&checked, &slot, &guard))
        {
            stop(instance).await;
            return Err(e);
        }
        let instance = current(&slot);
        tracing::info!(%mid, module = %name, "module loaded");
        let loaded = Loaded {
            dir,
            checked,
            state: ModuleState::Running,
            slot,
            guard,
            generation: 0,
            restarts: 0,
            history: vec![],
            last_exit: None,
        };
        modules.insert(mid, loaded);
        self.supervise(mid, 0, instance);
        Ok(mid)
    }

    /// Load several folders in dependency order. A cycle or a bad manifest starts nothing.
    pub async fn load_all(&self, dirs: &[PathBuf]) -> Result<Vec<Mid>> {
        let mut waiting = vec![];
        for d in dirs {
            waiting.push((d.clone(), manifest::read(d)?.manifest));
        }
        let mut names: BTreeSet<String> = waiting.iter().map(|(_, m)| m.name.clone()).collect();
        let mut order = vec![];
        while !waiting.is_empty() {
            let Some(i) = waiting
                .iter()
                .position(|(_, m)| m.deps.iter().all(|d| !names.contains(&d.name)))
            else {
                let stuck: Vec<&str> = waiting.iter().map(|(_, m)| m.name.as_str()).collect();
                return Err(conflict(
                    "kernel.dependency_cycle",
                    format!("dependency cycle between {}", stuck.join(", ")),
                ));
            };
            let (dir, m) = waiting.remove(i);
            names.remove(&m.name);
            order.push(dir);
        }
        let mut mids = vec![];
        for d in order {
            mids.push(self.load(d).await?);
        }
        Ok(mids)
    }

    /// Unload a module nothing else depends on. Calls already running may still finish.
    pub async fn unload(&self, mid: Mid) -> Result<()> {
        let mut modules = self.modules.lock().await;
        let name = modules
            .get(&mid)
            .map(|m| m.checked.manifest.name.clone())
            .ok_or_else(|| unknown(mid))?;
        let users: Vec<&str> = modules
            .values()
            .filter(|m| m.checked.manifest.deps.iter().any(|d| d.name == name))
            .map(|m| m.checked.manifest.name.as_str())
            .collect();
        if !users.is_empty() {
            return Err(conflict(
                "kernel.module_in_use",
                format!("`{name}` is needed by {}", users.join(", ")),
            ));
        }
        if let Some(m) = modules.remove(&mid) {
            self.kernel.remove_module(&name);
            stop(current(&m.slot)).await;
            tracing::info!(%mid, module = %name, "module unloaded");
        }
        Ok(())
    }

    /// Start the new code first and swap only when it is healthy: a broken reload changes nothing.
    pub async fn reload(&self, mid: Mid) -> Result<()> {
        let mut modules = self.modules.lock().await;
        let old = modules.get(&mid).ok_or_else(|| unknown(mid))?;
        let (dir, name, slot, guard) = (
            old.dir.clone(),
            old.checked.manifest.name.clone(),
            old.slot.clone(),
            old.guard.clone(),
        );
        let checked = manifest::read(&dir)?;
        if checked.manifest.name != name {
            return Err(conflict(
                "kernel.module_renamed",
                format!(
                    "the manifest is now `{}`, not `{name}`",
                    checked.manifest.name
                ),
            ));
        }
        check_deps(&modules, &checked)?;
        for m in modules.values() {
            for d in m.checked.manifest.deps.iter().filter(|d| d.name == name) {
                if !semver::VersionReq::parse(&d.version).is_ok_and(|r| r.matches(&checked.version))
                {
                    return Err(conflict(
                        "kernel.dependency_version",
                        format!("{} needs {name} {}", m.checked.manifest.name, d.version),
                    ));
                }
            }
        }
        let instance = self.start(mid, &dir, &checked).await?;
        // The handlers keep reading the same slot, so calls follow the swap.
        if let Err(e) = self
            .kernel
            .set_module(&name, capabilities(&checked, &slot, &guard))
        {
            stop(instance).await;
            return Err(e);
        }
        guard.reset();
        let previous = std::mem::replace(
            &mut *slot.write().unwrap_or_else(|e| e.into_inner()),
            instance,
        );
        let mut watch = None;
        if let Some(m) = modules.get_mut(&mid) {
            m.checked = checked;
            m.generation += 1;
            m.history.clear();
            m.state = ModuleState::Running;
            watch = Some((m.generation, current(&m.slot)));
        }
        if let Some((g, inst)) = watch {
            self.supervise(mid, g, inst);
        }
        stop(previous).await;
        tracing::info!(%mid, module = %name, "module reloaded");
        Ok(())
    }
}
