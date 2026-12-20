//! JSON-RPC 2.0 plumbing and the method table.

use serde_json::{Map, Value, json};

use crate::{Caller, LATEST_PROTOCOL, McpServer, SUPPORTED_PROTOCOLS};

/// JSON-RPC error object.
#[derive(Debug, Clone)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
    pub fn data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(-32602, message)
    }
    fn to_json(&self, id: Value) -> Value {
        let mut e = json!({ "code": self.code, "message": self.message });
        if let Some(d) = &self.data {
            e["data"] = d.clone();
        }
        json!({ "jsonrpc": "2.0", "id": id, "error": e })
    }
}

fn ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

const INSTRUCTIONS: &str = "Sotun business engine. Every tool is one capability: tool name = capability id with `.` replaced by `__` \
(`crm__lead__create` = `crm.lead.create`). Call `sotun__me__whoami` first to see your user, workspace and roles. \
Money and decimals are strings, never floats. `*__update` and `*__delete` need the `version` you last read. \
A failed call returns isError with a problem JSON: branch on `code`, read `errors[].path` and `hint`. \
Read the app definitions as resources (`sotun://apps`). \
To build or change an app: `sotun__app__draft` (validate YAML, writes nothing) then `sotun__app__apply` (dry run by default; \
`dry_run: false` is for platform operators); see `sotun://docs/agent-guide`.";

impl McpServer {
    /// One JSON-RPC message or a batch, as bytes. `None` = nothing to send back (notifications).
    pub async fn handle_bytes(&self, caller: &Caller, body: &[u8]) -> Option<Value> {
        match serde_json::from_slice::<Value>(body) {
            Ok(v) => self.handle_value(caller, v).await,
            Err(e) => Some(
                RpcError::new(-32700, "parse error")
                    .data(json!(e.to_string()))
                    .to_json(Value::Null),
            ),
        }
    }

    pub async fn handle_value(&self, caller: &Caller, v: Value) -> Option<Value> {
        match v {
            Value::Array(items) => {
                if items.is_empty() {
                    return Some(RpcError::new(-32600, "empty batch").to_json(Value::Null));
                }
                let mut out = vec![];
                for it in items {
                    if let Some(r) = self.handle_one(caller, it).await {
                        out.push(r);
                    }
                }
                if out.is_empty() {
                    None
                } else {
                    Some(Value::Array(out))
                }
            }
            other => self.handle_one(caller, other).await,
        }
    }

    async fn handle_one(&self, caller: &Caller, msg: Value) -> Option<Value> {
        let Some(obj) = msg.as_object() else {
            return Some(
                RpcError::new(-32600, "invalid request: expected a JSON object")
                    .to_json(Value::Null),
            );
        };
        let id = obj.get("id").cloned();
        let method = obj.get("method").and_then(Value::as_str);
        match (method, id) {
            // A response to a server request (we send none) or an unrecognisable object.
            (None, id) => {
                if obj.contains_key("result") || obj.contains_key("error") {
                    None
                } else {
                    Some(
                        RpcError::new(-32600, "invalid request: no `method`")
                            .to_json(id.unwrap_or(Value::Null)),
                    )
                }
            }
            // Notification: never answered. Unknown ones are ignored.
            (Some(m), None) => {
                tracing::debug!(method = m, "mcp notification");
                None
            }
            (Some(m), Some(id)) => {
                if !(id.is_string() || id.is_number()) {
                    return Some(
                        RpcError::new(-32600, "invalid request: `id` must be a string or a number")
                            .to_json(Value::Null),
                    );
                }
                let params = obj.get("params").cloned().unwrap_or(Value::Null);
                Some(match self.dispatch(caller, m, params).await {
                    Ok(r) => ok(id, r),
                    Err(e) => e.to_json(id),
                })
            }
        }
    }

    async fn dispatch(
        &self,
        caller: &Caller,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
        let p = match params {
            Value::Null => Map::new(),
            Value::Object(o) => o,
            _ => return Err(RpcError::invalid_params("`params` must be an object")),
        };
        match method {
            "initialize" => Ok(self.initialize(&p)),
            "server/discover" => Ok(self.discover()),
            "ping" => Ok(json!({})),
            "tools/list" => self.tools_list_for(caller, cursor(&p)?),
            "tools/call" => self.tools_call(caller, p).await,
            "resources/list" => self.resources_list(cursor(&p)?),
            "prompts/list" => Ok(self.prompts_list()),
            "prompts/get" => self.prompts_get(caller, &p),
            "resources/templates/list" => Ok(self.resource_templates()),
            "resources/read" => self.resources_read(caller, &p),
            _ => Err(RpcError::new(-32601, format!("method not found: {method}"))),
        }
    }
}

fn cursor(p: &Map<String, Value>) -> Result<Option<usize>, RpcError> {
    match p.get("cursor") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => s
            .parse::<usize>()
            .map(Some)
            .map_err(|_| RpcError::invalid_params("invalid cursor")),
        Some(_) => Err(RpcError::invalid_params("`cursor` must be a string")),
    }
}

impl McpServer {
    fn capabilities_json(&self) -> Value {
        let mut c = json!({
            "tools": { "listChanged": false },
            "resources": { "subscribe": false, "listChanged": false },
        });
        if self.has_prompts() {
            c["prompts"] = json!({ "listChanged": false });
        }
        c
    }

    fn initialize(&self, p: &Map<String, Value>) -> Value {
        let asked = p
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(LATEST_PROTOCOL);
        let version = if SUPPORTED_PROTOCOLS.contains(&asked) {
            asked
        } else {
            LATEST_PROTOCOL
        };
        json!({
            "protocolVersion": version,
            "capabilities": self.capabilities_json(),
            "serverInfo": { "name": "sotun", "title": "Sotun", "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
        })
    }

    /// `server/discover` (2026-07-28): what this server speaks, without a session.
    fn discover(&self) -> Value {
        json!({
            "supportedVersions": SUPPORTED_PROTOCOLS,
            "capabilities": self.capabilities_json(),
            "serverInfo": { "name": "sotun", "title": "Sotun", "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
            "_meta": { "sotun/tools": self.tool_count() },
        })
    }
}

/// Page size shared by the list methods.
pub(crate) const PAGE: usize = 200;

/// Slice `items` for `cursor`; returns the page and the next cursor.
pub(crate) fn page<T: Clone>(
    items: &[T],
    cursor: Option<usize>,
) -> Result<(Vec<T>, Option<String>), RpcError> {
    let start = cursor.unwrap_or(0);
    if start > items.len() {
        return Err(RpcError::invalid_params("invalid cursor"));
    }
    let end = (start + PAGE).min(items.len());
    Ok((
        items[start..end].to_vec(),
        (end < items.len()).then(|| end.to_string()),
    ))
}
