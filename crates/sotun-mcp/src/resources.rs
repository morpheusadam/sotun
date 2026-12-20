//! `resources/list`, `resources/templates/list`, `resources/read`: what the instance is made of.
//!
//! | uri                                  | content                                             |
//! |--------------------------------------|-----------------------------------------------------|
//! | `sotun://apps`                       | every app: key, title, version, model keys          |
//! | `sotun://apps/{app}`                 | the app definition (models, views; no policies)     |
//! | `sotun://apps/{app}/models/{model}`  | one model definition (fields, types, constraints)   |
//! | `sotun://capabilities`               | every capability on this door with its schemas      |
//! | `sotun://docs/agent-guide`           | how to drive Sotun as an agent                      |

use serde_json::{Map, Value, json};
use sotun_model::AppDef;
use sotun_types::Door;

use crate::rpc::{RpcError, page};
use crate::{Caller, McpServer};

/// Loaded app definitions, registered as a kernel resource by sotun-server so this door can show
/// them. Definitions are platform-wide (no tenant data); reading them still needs a signed-in caller.
#[derive(Debug, Clone, Default)]
pub struct AppCatalog(pub Vec<AppDef>);

const AGENT_GUIDE: &str = include_str!("../../../docs/agent-guide.md");

fn res(uri: &str, name: &str, description: &str, mime: &str) -> Value {
    json!({ "uri": uri, "name": name, "description": description, "mimeType": mime })
}

fn app_json(app: &AppDef) -> Value {
    let mut v = serde_json::to_value(app).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.remove("policies");
    }
    v
}

impl McpServer {
    fn catalog(&self) -> AppCatalog {
        self.kernel
            .resource::<AppCatalog>()
            .map(|a| (*a).clone())
            .unwrap_or_default()
    }

    pub(crate) fn resources_list(&self, cursor: Option<usize>) -> Result<Value, RpcError> {
        let cat = self.catalog();
        let mut all = vec![
            res(
                "sotun://apps",
                "Apps",
                "Every installed app with its model keys",
                "application/json",
            ),
            res(
                "sotun://capabilities",
                "Capabilities",
                "Every capability callable through MCP, with input and output schemas",
                "application/json",
            ),
            res(
                "sotun://docs/agent-guide",
                "Agent guide",
                "How to authenticate, call capabilities and read errors",
                "text/markdown",
            ),
        ];
        all.extend(self.extra_resources_json());
        for app in &cat.0 {
            all.push(res(
                &format!("sotun://apps/{}", app.app),
                &app.app,
                &format!("App definition: {}", app.title.get("en")),
                "application/json",
            ));
            for (key, m) in &app.models {
                all.push(res(
                    &format!("sotun://apps/{}/models/{key}", app.app),
                    &format!("{}.{key}", app.app),
                    &format!("Model definition: {}", m.title.get("en")),
                    "application/json",
                ));
            }
        }
        let (slice, next) = page(&all, cursor)?;
        let mut r = json!({ "resources": slice, "ttlMs": 60000, "cacheScope": "principal" });
        if let Some(n) = next {
            r["nextCursor"] = json!(n);
        }
        Ok(r)
    }

    pub(crate) fn resource_templates(&self) -> Value {
        json!({ "resourceTemplates": [
            { "uriTemplate": "sotun://apps/{app}", "name": "App definition", "mimeType": "application/json" },
            { "uriTemplate": "sotun://apps/{app}/models/{model}", "name": "Model definition", "mimeType": "application/json" },
        ] })
    }

    pub(crate) fn resources_read(
        &self,
        caller: &Caller,
        p: &Map<String, Value>,
    ) -> Result<Value, RpcError> {
        if caller.principal.user_id.is_none() {
            return Err(RpcError::new(
                -32001,
                "sign in first: resources need an authenticated caller",
            ));
        }
        let uri = p
            .get("uri")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("`uri` is required"))?;
        let not_found = || {
            RpcError::new(-32002, format!("resource not found: {uri}")).data(json!({ "uri": uri }))
        };
        if let Some((m, t)) = self.extra_resource_text(uri) {
            return Ok(json!({ "contents": [{ "uri": uri, "mimeType": m, "text": t }] }));
        }
        let path = uri.strip_prefix("sotun://").ok_or_else(not_found)?;
        let parts: Vec<&str> = path.split('/').collect();
        let cat = self.catalog();
        let (mime, text) = match parts.as_slice() {
            ["apps"] => {
                let items: Vec<Value> = cat
                    .0
                    .iter()
                    .map(|a| json!({ "app": a.app, "title": a.title.get("en"), "version": a.version, "depends_on": a.depends_on, "models": a.models.keys().collect::<Vec<_>>() }))
                    .collect();
                (
                    "application/json",
                    serde_json::to_string_pretty(&json!({ "items": items })),
                )
            }
            ["apps", app] => {
                let a = cat.0.iter().find(|a| a.app == *app).ok_or_else(not_found)?;
                (
                    "application/json",
                    serde_json::to_string_pretty(&app_json(a)),
                )
            }
            ["apps", app, "models", model] => {
                let m = cat
                    .0
                    .iter()
                    .find(|a| a.app == *app)
                    .and_then(|a| a.model(model))
                    .ok_or_else(not_found)?;
                ("application/json", serde_json::to_string_pretty(m))
            }
            ["capabilities"] => {
                let items = self.kernel.capabilities(Door::Mcp);
                (
                    "application/json",
                    serde_json::to_string_pretty(&json!({ "items": items })),
                )
            }
            ["docs", "agent-guide"] => ("text/markdown", Ok(AGENT_GUIDE.to_string())),
            _ => match self.extra_resource_text(uri) {
                Some((m, t)) => {
                    return Ok(json!({ "contents": [{ "uri": uri, "mimeType": m, "text": t }] }));
                }
                None => return Err(not_found()),
            },
        };
        let text =
            text.map_err(|e| RpcError::new(-32603, format!("cannot render resource: {e}")))?;
        Ok(json!({ "contents": [{ "uri": uri, "mimeType": mime, "text": text }] }))
    }
}
