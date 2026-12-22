//! Module instances: ids, lifecycle states, signals and the trait every sandbox tier implements.

use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::Result;
use crate::abi::{Reply, Request};

/// Module id (the PID of this kernel). Never reused while the host state file lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Mid(pub u64);

impl std::fmt::Display for Mid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleState {
    Loading,
    Running,
    Stopping,
    Stopped,
    Crashed,
    Failed,
}

impl ModuleState {
    /// The single transition table. Any other move is a kernel bug.
    pub fn can(self, to: ModuleState) -> bool {
        use ModuleState::*;
        matches!(
            (self, to),
            (Loading, Running | Failed | Stopping | Crashed)
                | (Running, Stopping | Crashed)
                | (Stopping, Stopped)
                | (Crashed, Loading | Failed | Stopping)
                | (Failed, Stopping)
                | (Stopped | Failed, Loading)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Signal {
    Term,
    Kill,
    /// Reload configuration.
    Hup,
    Stop,
    Cont,
}

/// How an instance ended.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExitStatus {
    /// True only for a requested stop that ended cleanly.
    pub clean: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ModuleStats {
    pub cpu_ms: u64,
    pub rss_bytes: u64,
    pub tasks: u32,
    pub calls: u64,
    pub restarts: u32,
}

/// A running module, whatever isolates it.
pub trait ModuleInstance: Send + Sync + 'static {
    fn mid(&self) -> Mid;
    /// Send one request; the future fails after `timeout`.
    fn call(&self, req: Request, timeout: Duration) -> BoxFuture<'_, Result<Reply>>;
    fn signal(&self, s: Signal) -> BoxFuture<'_, Result<()>>;
    /// Resolves once the instance is gone (immediately if it already is).
    fn wait(&self) -> BoxFuture<'_, ExitStatus>;
    fn stats(&self) -> ModuleStats;
}
