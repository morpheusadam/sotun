//! Seams the supervisor and sandbox crates implement. The core spawns nothing itself.

use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::Result;
use crate::manifest::{Entry, ResourceLimits, SandboxTier};
use crate::module::{Mid, ModuleInstance};

/// Everything a sandbox needs to start one instance.
#[derive(Debug, Clone)]
pub struct SpawnSpec {
    pub mid: Mid,
    pub name: String,
    /// Module code, read only to the module.
    pub code_dir: PathBuf,
    /// The module's only writable place.
    pub data_dir: PathBuf,
    pub entry: Entry,
    pub resources: ResourceLimits,
}

/// One isolation tier.
pub trait Sandbox: Send + Sync + 'static {
    fn tier(&self) -> SandboxTier;
    fn spawn(&self, spec: SpawnSpec) -> BoxFuture<'_, Result<Arc<dyn ModuleInstance>>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriverClass {
    Storage,
    Database,
    Llm,
    Notifier,
    MarketData,
    Auth,
    Runner,
}

/// A swappable backend, contributed at extension point `sotun.driver.<class>`.
pub trait Driver: Send + Sync + 'static {
    fn class(&self) -> DriverClass;
    fn name(&self) -> &str;
}
