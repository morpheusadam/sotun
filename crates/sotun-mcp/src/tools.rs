//! `tools/list` and `tools/call`.

use std::collections::HashMap;

use serde_json::{Map, Value, json};
use sotun_kernel::{CapKind, CapabilityDescriptor, Ctx, Kernel, Tier};
use sotun_types::Door;

use crate::limits::RateClass;
use crate::rpc::{RpcError, page};

/// JSON-RPC error code for a rate-limited call (mapped to HTTP 429 by the HTTP door).
pub const RATE_LIMITED: i64 = -32029;
/// Largest tool result text (about 25k tokens).
const MAX_RESULT_BYTES: usize = 100_000;
use crate::{McpServer, problem};

/// Tool name for a capability id: `crm.lead.create` -> `crm__lead__create`.
pub fn tool_name(capability_id: &str) -> String {
    capability_id.replace('.', "__")
}

/// Best-effort inverse of [`tool_name`]. The server itself uses its registry lookup, so an id that
/// contains `__` still round-trips there.
pub fn capability_id(tool: &str) -> String {
    tool.replace("__", ".")
}

/// Extra tool names for capabilities (a kernel resource), e.g. names an older server had:
/// `("list_videos", "video.video.list")`. Ignored when the capability is not exposed on MCP or the
/// name is already taken.
#[derive(Debug, Clone, Default)]
pub struct McpAliases(pub Vec<(String, String)>);

pub(crate) struct ToolIndex {
    /// `(tool name, capability id)` sorted by id.
    entries: Vec<(String, String)>,
    by_name: HashMap<String, String>,
}

impl ToolIndex {
    pub(crate) fn build(kernel: &Kernel, max_tier: Option<Tier>) -> Self {
        let mut entries = vec![];
        let mut by_name = HashMap::new();
        let allowed = |t: Tier| match max_tier {
            None => true,
            Some(m) => rank(t) <= rank(m),
        };
        for c in kernel
            .capabilities_snapshot(Door::Mcp)
            .into_iter()
            .filter(|c| allowed(c.tier))
        {
            let name = tool_name(&c.id);
            if by_name.contains_key(&name) {
                tracing::warn!(tool = %name, id = %c.id, "two capabilities map to the same MCP tool name; the second is skipped");
                continue;
            }
            by_name.insert(name.clone(), c.id.clone());
            entries.push((name, c.id.clone()));
        }
        if let Ok(aliases) = kernel.resource::<McpAliases>() {
            for (name, id) in &aliases.0 {
                let exposed = kernel
                    .capabilities_snapshot(Door::Mcp)
                    .iter()
                    .any(|c| &c.id == id && allowed(c.tier));
                if exposed && !by_name.contains_key(name) {
                    by_name.insert(name.clone(), id.clone());
                    entries.push((name.clone(), id.clone()));
                }
            }
        }
        Self { entries, by_name }
    }
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

fn rank(t: Tier) -> u8 {
    match t {
        Tier::Read => 0,
        Tier::Draft => 1,
        Tier::Post => 2,
        Tier::Admin => 3,
    }
}

fn object_schema(v: &Value) -> Value {
    if v.get("type").and_then(Value::as_str) == Some("object") {
        v.clone()
    } else {
        json!({ "type": "object" })
    }
}

fn tool_json(name: &str, c: &CapabilityDescriptor) -> Value {
    let mut t = json!({
        "name": name,
        "title": c.title,
        "description": if c.description.is_empty() { &c.title } else { &c.description },
        "inputSchema": object_schema(&c.input_schema),
        "annotations": {
            "title": c.title,
            "readOnlyHint": c.kind == CapKind::Query || c.tier == Tier::Read,
            "destructiveHint": c.kind == CapKind::Command && matches!(c.tier, Tier::Post | Tier::Admin),
            "idempotentHint": c.idempotent,
            "openWorldHint": false,
        },
        "_meta": { "sotun/capability": c.id, "sotun/tier": c.tier, "sotun/kind": c.kind, "sotun/tenant_scoped": c.tenant_scoped },
    });
    // MCP requires an outputSchema to describe an object.
    if c.output_schema.get("type").and_then(Value::as_str) == Some("object") {
        t["outputSchema"] = c.output_schema.clone();
    }
    t
}

impl McpServer {
    pub(crate) fn tools_list_page(&self, cursor: Option<usize>) -> Result<Value, RpcError> {
        // Built per request: modules are loaded and unloaded while the server runs.
        let index = ToolIndex::build(&self.kernel, self.max_tier);
        let (slice, next) = page(&index.entries, cursor)?;
        let tools: Vec<Value> = slice
            .iter()
            .filter_map(|(name, id)| self.kernel.describe(id).map(|c| tool_json(name, &c)))
            .collect();
        let mut r = json!({ "tools": tools, "ttlMs": 60000, "cacheScope": "principal" });
        if let Some(n) = next {
            r["nextCursor"] = json!(n);
        }
        Ok(r)
    }

    /// `tools/list` for one caller: a tool the caller can never run (no grant, not an admin, wrong
    /// door) is not listed. Errors that depend on the call (tenant missing, bad input) keep it.
    pub(crate) fn tools_list_for(
        &self,
        caller: &crate::Caller,
        cursor: Option<usize>,
    ) -> Result<Value, RpcError> {
        let index = ToolIndex::build(&self.kernel, self.max_tier);
        let ctx = Ctx::new(&self.kernel, caller.principal.clone(), Door::Mcp);
        let visible: Vec<(String, String)> = index
            .entries
            .iter()
            .filter(|(_, id)| match self.kernel.check_access(&ctx, id) {
                Ok(_) => true,
                Err(e) => !matches!(e.status, 401 | 403),
            })
            .cloned()
            .collect();
        let (slice, next) = page(&visible, cursor)?;
        let tools: Vec<Value> = slice
            .iter()
            .filter_map(|(name, id)| self.kernel.describe(id).map(|c| tool_json(name, &c)))
            .collect();
        let mut r = json!({ "tools": tools, "ttlMs": 60000, "cacheScope": "principal" });
        if let Some(n) = next {
            r["nextCursor"] = json!(n);
        }
        Ok(r)
    }

    pub(crate) async fn tools_call(
        &self,
        caller: &crate::Caller,
        p: Map<String, Value>,
    ) -> Result<Value, RpcError> {
        let name = p
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("`name` (tool name) is required"))?;
        let index = ToolIndex::build(&self.kernel, self.max_tier);
        let id = index.by_name.get(name).ok_or_else(|| {
            RpcError::invalid_params(format!("unknown tool: {name}"))
                .data(json!({ "hint": "list tools with tools/list" }))
        })?;
        let args = match p.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(v @ Value::Object(_)) => v.clone(),
            Some(_) => return Err(RpcError::invalid_params("`arguments` must be an object")),
        };
        let idem = p
            .get("_meta")
            .and_then(|m| m.get("sotun/idempotency_key"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| caller.idempotency_key.clone());
        if let Some(c) = self.kernel.describe(id) {
            let key = format!(
                "{:?}/{:?}",
                caller.principal.user_id, caller.principal.tenant_id
            );
            if let Err(secs) = self.limiter.check(&key, RateClass::of(&c)) {
                return Err(RpcError::new(RATE_LIMITED, "rate limit exceeded")
                    .data(json!({ "retry_after_secs": secs, "code": "rate_limited" })));
            }
        }
        let ctx =
            Ctx::new(&self.kernel, caller.principal.clone(), Door::Mcp).with_idempotency_key(idem);
        Ok(match self.kernel.execute(ctx, id, args).await {
            Ok(out) => {
                let mut text = serde_json::to_string(&out).unwrap_or_default();
                let mut r =
                    json!({ "content": [{ "type": "text", "text": text }], "isError": false });
                if text.len() > MAX_RESULT_BYTES {
                    // Keep an agent's context small: cut the text, drop the structured copy.
                    let mut cut = MAX_RESULT_BYTES;
                    while !text.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    text.truncate(cut);
                    r = json!({ "content": [{ "type": "text", "text": text }], "isError": false,
                        "_meta": { "truncated": true, "next_cursor": out.get("next_cursor").cloned().unwrap_or(Value::Null) } });
                } else if out.is_object() {
                    r["structuredContent"] = out;
                }
                r
            }
            Err(e) => {
                json!({ "content": [{ "type": "text", "text": serde_json::to_string(&problem(&e)).unwrap_or_default() }], "isError": true })
            }
        })
    }
}
