//! `sotun-module.yaml` schema v1 as plain types. Parsing and validation live in the supervisor.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sotun_types::Door;

use crate::{CapKind, Tier};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxTier {
    Wasm,
    Process,
    Container,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Process tier: argv, run inside the module folder without a shell.
    #[serde(default)]
    pub command: Vec<String>,
    /// Wasm tier: file inside the module folder.
    #[serde(default)]
    pub module: Option<String>,
    /// Container tier: image reference.
    #[serde(default)]
    pub image: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleCapability {
    pub id: String,
    pub kind: CapKind,
    pub tier: Tier,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: String,
    /// JSON Schema file inside the module folder.
    #[serde(default)]
    pub input: Option<String>,
    #[serde(default)]
    pub expose: Vec<Door>,
    #[serde(default)]
    pub idempotent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FsGrant {
    pub path: String,
    #[serde(default = "ro")]
    pub access: String,
}

fn ro() -> String {
    "ro".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum NetGrant {
    /// `none` or `host`.
    Mode(String),
    Hosts(Vec<String>),
}

impl Default for NetGrant {
    fn default() -> Self {
        NetGrant::Mode("none".into())
    }
}

/// What the module may use. Everything not listed is denied.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Permissions {
    pub fs: Vec<FsGrant>,
    pub net: NetGrant,
    pub secrets: Vec<String>,
    pub calls: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Rt,
    Normal,
    Batch,
    Idle,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ResourceLimits {
    pub memory_mb: u64,
    pub cpu_percent: u32,
    pub tasks: u32,
    pub open_files: u32,
    pub call_timeout_ms: u64,
    pub jobs: u32,
    pub priority: Priority,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            memory_mb: 256,
            cpu_percent: 50,
            tasks: 64,
            open_files: 256,
            call_timeout_ms: 30_000,
            jobs: 4,
            priority: Priority::Normal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestartKind {
    Always,
    OnFailure,
    Never,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RestartPolicy {
    pub policy: RestartKind,
    pub max: u32,
    pub window_s: u64,
    pub backoff_ms: u64,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self {
            policy: RestartKind::OnFailure,
            max: 5,
            window_s: 60,
            backoff_ms: 200,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct HealthCheck {
    pub interval_s: u64,
    pub timeout_ms: u64,
    pub watchdog_s: u64,
}

impl Default for HealthCheck {
    fn default() -> Self {
        Self {
            interval_s: 10,
            timeout_ms: 1000,
            watchdog_s: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    pub name: String,
    /// Semver requirement, e.g. `^1`.
    #[serde(default = "any")]
    pub version: String,
}

fn any() -> String {
    "*".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleManifest {
    pub name: String,
    pub version: String,
    pub abi: u32,
    #[serde(default)]
    pub title: BTreeMap<String, String>,
    pub tier: SandboxTier,
    pub entry: Entry,
    #[serde(default)]
    pub capabilities: Vec<ModuleCapability>,
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default)]
    pub resources: ResourceLimits,
    #[serde(default)]
    pub restart: RestartPolicy,
    #[serde(default)]
    pub health: HealthCheck,
    #[serde(default)]
    pub deps: Vec<Dependency>,
}
