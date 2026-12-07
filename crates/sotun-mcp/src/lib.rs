//! # sotun-mcp  (M3 owns this crate; M1 ships the entry points)
//!
//! Hand-written MCP server (JSON-RPC 2.0; no SDK dependency, see docs/DECISIONS.md).
//! Mapping:
//! - `tools/list`  -> `kernel.capabilities(Door::Mcp)`; tool name = capability id with `.`
//!   replaced by `__` (`crm__lead__create`), `inputSchema` = descriptor `input_schema`,
//!   annotations: `readOnlyHint` = kind Query, `destructiveHint` = tier Post/Admin,
//!   `idempotentHint` = descriptor `idempotent`.
//! - `tools/call`  -> `kernel.execute(Ctx::new(kernel, principal, Door::Mcp), id, args)`;
//!   `sotun_types::Error` becomes a tool result with `isError: true` and the problem JSON as text
//!   (so agents see `code`, `errors[].path` and `hint`).
//! - `resources/list|read` (M3): app definitions and docs (`sotun://apps/crm/models/lead`).
//!
//! Transports: [`serve_stdio`] (CLI `sotun mcp --tenant <slug>`, authenticated by an API token
//! in `SOTUN_TOKEN`) and Streamable HTTP at `POST /mcp` (M3, mounted by sotun-server).

use serde_json::{Value, json};
use sotun_kernel::{Ctx, Kernel};
use sotun_types::{Door, Error, Principal, Result};

/// Tool name for a capability id.
pub fn tool_name(capability_id: &str) -> String {
    capability_id.replace('.', "__")
}

/// Capability id for a tool name.
pub fn capability_id(tool: &str) -> String {
    tool.replace("__", ".")
}

/// `tools/list` result for a kernel (works today; M3 adds pagination + annotations).
pub fn list_tools(kernel: &Kernel) -> Value {
    let tools: Vec<Value> = kernel
        .capabilities(Door::Mcp)
        .into_iter()
        .map(|c| json!({ "name": tool_name(&c.id), "description": if c.description.is_empty() { &c.title } else { &c.description }, "inputSchema": c.input_schema }))
        .collect();
    json!({ "tools": tools })
}

/// `tools/call` (works today).
pub async fn call_tool(kernel: &Kernel, principal: Principal, tool: &str, args: Value) -> Result<Value> {
    kernel.execute(Ctx::new(kernel, principal, Door::Mcp), &capability_id(tool), args).await
}

/// Run the MCP stdio loop. M3.
pub async fn serve_stdio(_kernel: Kernel, _principal: Principal) -> Result<()> {
    Err(Error::not_implemented().detail("MCP stdio transport arrives in M3"))
}
