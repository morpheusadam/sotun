//! K3: the supervisor (init). Watches every module instance, restarts it per its restart policy
//! (with backoff and an intensity limit, like Erlang/OTP), kills hung ones (health + watchdog),
//! and brings the whole set down in reverse dependency order.

use std::time::Instant;

use super::*;

const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Health probes in a row that may fail before the instance is killed.
const HEALTH_FAILS: u32 = 3;

fn set(m: &mut Loaded, to: ModuleState) {
    debug_assert!(m.state.can(to), "bad transition {:?} -> {to:?}", m.state);
    m.state = to;
}

impl Loader {
    /// Watch one running instance: restart on exit, probe its health.
    pub(super) fn supervise(&self, mid: Mid, generation: u64, instance: Arc<dyn ModuleInstance>) {
        let me = self.me.clone();
        let inst = instance.clone();
        tokio::spawn(async move {
            let exit = inst.wait().await;
            if let Some(l) = me.upgrade() {
                l.on_exit(mid, generation, exit).await;
            }
        });
        let me = self.me.clone();
        tokio::spawn(async move {
            let h = match me.upgrade() {
                Some(l) => l.modules.lock().await.get(&mid).map(|m| {
                    let h = &m.checked.manifest.health;
                    (h.interval_s, h.timeout_ms, h.watchdog_s)
                }),
                None => None,
            };
            if let Some((interval, timeout, watchdog)) = h.filter(|h| h.0 > 0) {
                health_loop(instance, interval, timeout, watchdog).await;
            }
        });
    }

    async fn on_exit(self: Arc<Self>, mid: Mid, generation: u64, exit: ExitStatus) {
        {
            let mut modules = self.modules.lock().await;
            let Some(m) = modules.get_mut(&mid) else {
                return;
            };
            // A reload or unload already replaced this instance on purpose.
            if m.generation != generation || m.state != ModuleState::Running {
                return;
            }
            let name = m.checked.manifest.name.clone();
            m.last_exit = Some(exit.detail.clone());
            let restart = match m.checked.manifest.restart.policy {
                RestartKind::Always => true,
                RestartKind::OnFailure => !exit.clean,
                RestartKind::Never => false,
            };
            if !restart && exit.clean {
                set(m, ModuleState::Stopping);
                set(m, ModuleState::Stopped);
                tracing::info!(%mid, module = %name, "module stopped");
                return;
            }
            set(m, ModuleState::Crashed);
            tracing::warn!(%mid, module = %name, exit = %exit.detail, "module crashed");
            if !restart {
                return;
            }
        }
        self.restart_loop(mid, generation).await;
    }

    /// Restart a crashed module with growing backoff until it runs, or the restart intensity
    /// (`max` restarts per `window_s`) is exceeded and it is marked `failed`.
    async fn restart_loop(self: Arc<Self>, mid: Mid, generation: u64) {
        loop {
            let delay = {
                let mut modules = self.modules.lock().await;
                let Some(m) = modules.get_mut(&mid) else {
                    return;
                };
                if m.generation != generation || m.state != ModuleState::Crashed {
                    return;
                }
                let p = m.checked.manifest.restart.clone();
                let now = Instant::now();
                let window = Duration::from_secs(p.window_s);
                m.history.retain(|t| now.duration_since(*t) < window);
                if m.history.len() as u32 >= p.max {
                    set(m, ModuleState::Failed);
                    tracing::error!(%mid, module = %m.checked.manifest.name,
                        "restart limit reached, module failed");
                    return;
                }
                m.history.push(now);
                let n = (m.history.len() as u32 - 1).min(10);
                Duration::from_millis(p.backoff_ms)
                    .saturating_mul(1 << n)
                    .min(MAX_BACKOFF)
            };
            tokio::time::sleep(delay).await;
            let mut modules = self.modules.lock().await;
            let Some(m) = modules.get(&mid) else {
                return;
            };
            if m.generation != generation || m.state != ModuleState::Crashed {
                return;
            }
            let (dir, checked) = (m.dir.clone(), m.checked.clone());
            // Start order: a module waits (as a failed attempt) while a dependency is down.
            if let Err(e) = check_deps(&modules, &checked) {
                tracing::warn!(%mid, "restart waits for dependency: {}", e.code);
                continue;
            }
            if let Some(m) = modules.get_mut(&mid) {
                set(m, ModuleState::Loading);
            }
            let started = self.start(mid, &dir, &checked).await;
            let Some(m) = modules.get_mut(&mid) else {
                return;
            };
            match started {
                Ok(instance) => {
                    *m.slot.write().unwrap_or_else(|e| e.into_inner()) = instance.clone();
                    m.guard.reset();
                    m.generation += 1;
                    m.restarts += 1;
                    set(m, ModuleState::Running);
                    tracing::info!(%mid, module = %m.checked.manifest.name, "module restarted");
                    let g = m.generation;
                    drop(modules);
                    self.supervise(mid, g, instance);
                    return;
                }
                Err(e) => {
                    m.last_exit = Some(e.detail.clone().unwrap_or(e.code.to_string()));
                    set(m, ModuleState::Crashed);
                }
            }
        }
    }

    /// Send a signal to the running instance (`sotun kill`).
    pub async fn signal(&self, mid: Mid, s: Signal) -> Result<()> {
        let instance = {
            let modules = self.modules.lock().await;
            current(&modules.get(&mid).ok_or_else(|| unknown(mid))?.slot)
        };
        instance.signal(s).await
    }

    /// Start a stopped, crashed or failed module again (restart budget is reset).
    pub async fn revive(&self, mid: Mid) -> Result<()> {
        let Some(me) = self.me.upgrade() else {
            return Ok(());
        };
        let generation = {
            let mut modules = self.modules.lock().await;
            let m = modules.get_mut(&mid).ok_or_else(|| unknown(mid))?;
            match m.state {
                ModuleState::Stopped | ModuleState::Failed => {
                    set(m, ModuleState::Loading);
                    set(m, ModuleState::Crashed);
                }
                ModuleState::Crashed => {}
                _ => {
                    return Err(conflict(
                        "kernel.module_running",
                        format!("module {mid} is {:?}", m.state),
                    ));
                }
            }
            m.history.clear();
            m.generation += 1;
            m.generation
        };
        tokio::spawn(me.restart_loop(mid, generation));
        Ok(())
    }

    /// Stop everything: a module goes down before the modules it depends on.
    pub async fn shutdown(&self) -> Result<()> {
        loop {
            let next = {
                let modules = self.modules.lock().await;
                modules
                    .iter()
                    .find(|(_, m)| {
                        let n = &m.checked.manifest.name;
                        !modules
                            .values()
                            .any(|o| o.checked.manifest.deps.iter().any(|d| &d.name == n))
                    })
                    .map(|(mid, _)| *mid)
            };
            match next {
                Some(mid) => self.unload(mid).await?,
                None => return Ok(()),
            }
        }
    }
}
/// Probe module.health: any answer, even an error reply, means alive. After HEALTH_FAILS silent
/// probes, or when nothing answered for
/// `watchdog_s`, the instance is killed and the watcher restarts it.
async fn health_loop(
    instance: Arc<dyn ModuleInstance>,
    interval: u64,
    timeout: u64,
    watchdog: u64,
) {
    let (mut fails, mut last_ok) = (0u32, Instant::now());
    loop {
        tokio::select! {
            _ = instance.wait() => return,
            _ = tokio::time::sleep(Duration::from_secs(interval)) => {}
        }
        let probe = request("module.health", json!({}), json!({}));
        match instance.call(probe, Duration::from_millis(timeout)).await {
            Ok(_) => (fails, last_ok) = (0, Instant::now()),
            Err(_) => fails += 1,
        }
        let stale = watchdog > 0 && last_ok.elapsed() > Duration::from_secs(watchdog);
        if fails >= HEALTH_FAILS || stale {
            tracing::warn!(mid = %instance.mid(), fails, "module is hung, killing it");
            let _ = instance.signal(Signal::Kill).await;
            return;
        }
    }
}
