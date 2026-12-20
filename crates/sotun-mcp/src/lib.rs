//! # sotun-mcp
//!
//! The MCP door. Hand-written MCP server (JSON-RPC 2.0; no SDK dependency, see docs/DECISIONS.md),
//! transport-agnostic: [`McpServer::handle_bytes`] takes one JSON-RPC message (or batch) and the
//! [`Caller`] the door already authenticated, and returns the response to send (or `None` for
//! notifications). Transports:
//! - [`serve_stdio`] (`sotun mcp`): newline-delimited JSON on stdin/stdout.
//! - Streamable HTTP: `POST /mcp` and `POST /mcp/{slug}`, mounted by sotun-server, which resolves
//!   the principal with the same extractors as REST (API token, session, tenant membership).
//!
//! Mapping:
//! - `tools/list`  -> `kernel.capabilities(Door::Mcp)`; tool name = capability id with `.` replaced
//!   by `__` (`crm__lead__create`), `inputSchema`/`outputSchema` = descriptor schemas, annotations
//!   `readOnlyHint` (kind Query), `destructiveHint` (tier Post/Admin), `idempotentHint`.
//! - `tools/call`  -> `kernel.execute(Ctx::new(kernel, principal, Door::Mcp), id, args)`: the same
//!   door check, tenant check, authorization and handler as REST. A failure becomes a tool result
//!   with `isError: true` and the problem JSON as text (`code`, `errors[].path`, `hint`).
//! - `resources/*` -> app definitions (`sotun://apps/crm/models/lead`), the capability catalog
//!   (`sotun://capabilities`) and the agent guide (`sotun://docs/agent-guide`).

mod extras;
mod limits;
mod resources;
mod rpc;
mod stdio;
mod tools;

use serde_json::{Value, json};
use sotun_kernel::{Kernel, Tier};
use sotun_types::{Error, Principal};

pub use extras::{ExtraPrompt, ExtraResource, McpExtras};
pub use limits::{RateClass, RateLimiter, RateLimits};
pub use resources::AppCatalog;
pub use rpc::RpcError;
pub use stdio::{serve_io, serve_stdio};
pub use tools::McpAliases;
pub use tools::RATE_LIMITED;
pub use tools::{capability_id, tool_name};

/// Newest MCP revision this server speaks.
pub const LATEST_PROTOCOL: &str = "2026-07-28";
/// Revisions it accepts from a client (the client's choice is echoed when listed here).
pub const SUPPORTED_PROTOCOLS: [&str; 5] = [
    "2026-07-28",
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];

/// Who is calling: built by a door from a verified credential, never from the JSON-RPC message.
#[derive(Debug, Clone)]
pub struct Caller {
    pub principal: Principal,
    /// From the `Idempotency-Key` header (HTTP); a tool call may override it with
    /// `params._meta["sotun/idempotency_key"]`.
    pub idempotency_key: Option<String>,
}

impl Caller {
    pub fn new(principal: Principal) -> Self {
        Self {
            principal,
            idempotency_key: None,
        }
    }
}

/// One MCP server per kernel; cheap to clone.
#[derive(Clone)]
pub struct McpServer {
    kernel: Kernel,
    limiter: RateLimiter,
    /// Highest tier this server lists and runs; `None` = no cap.
    max_tier: Option<Tier>,
}

impl McpServer {
    pub fn new(kernel: Kernel) -> Self {
        Self::with_limits(kernel, RateLimiter::default())
    }

    /// A server with its own rate limiter (tests inject a clock).
    pub fn with_limits(kernel: Kernel, limiter: RateLimiter) -> Self {
        Self {
            kernel,
            limiter,
            max_tier: None,
        }
    }

    /// Cap the tier of every tool this door lists or runs (an app that must never let an AI client
    /// post or administer sets `Tier::Draft`). Tools above it are unknown to this door.
    pub fn with_max_tier(mut self, tier: Tier) -> Self {
        self.max_tier = Some(tier);
        self
    }

    pub fn kernel(&self) -> &Kernel {
        &self.kernel
    }

    /// Number of tools this server lists.
    pub fn tool_count(&self) -> usize {
        tools::ToolIndex::build(&self.kernel, self.max_tier).len()
    }
}

/// A `sotun_types::Error` as problem JSON (same shape as the REST problem+json body).
pub fn problem(e: &Error) -> Value {
    let mut v = json!({ "type": format!("urn:sotun:problem:{}", e.code), "status": e.status, "code": e.code });
    if let Some(d) = &e.detail {
        v["detail"] = json!(d);
    }
    if !e.errors.is_empty() {
        v["errors"] = serde_json::to_value(&e.errors).unwrap_or(Value::Null);
    }
    if let Some(s) = e.retry_after_secs {
        v["retry_after_secs"] = json!(s);
    }
    v
}

/// Compatibility helper: `tools/list` result for a kernel (first page, no cursor).
pub fn list_tools(kernel: &Kernel) -> Value {
    McpServer::new(kernel.clone())
        .tools_list_page(None)
        .unwrap_or_else(|_| json!({ "tools": [] }))
}
