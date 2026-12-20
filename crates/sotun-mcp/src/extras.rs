//! App-supplied static resources and prompts (a kernel resource), so an app can add its entry guide
//! or a prompt template without this crate knowing about it.

use serde_json::{Map, Value, json};

use crate::rpc::RpcError;
use crate::{Caller, McpServer};

/// One static text resource.
#[derive(Debug, Clone)]
pub struct ExtraResource {
    pub uri: String,
    pub name: String,
    pub description: String,
    pub mime: String,
    pub text: String,
}

/// One prompt template; `{arg}` in `template` is replaced by the argument value.
#[derive(Debug, Clone)]
pub struct ExtraPrompt {
    pub name: String,
    pub description: String,
    /// `(argument name, description, required)`.
    pub arguments: Vec<(String, String, bool)>,
    pub template: String,
}

/// Registered as a kernel resource by the app.
#[derive(Debug, Clone, Default)]
pub struct McpExtras {
    pub resources: Vec<ExtraResource>,
    pub prompts: Vec<ExtraPrompt>,
}

impl McpServer {
    fn extras(&self) -> McpExtras {
        self.kernel
            .resource::<McpExtras>()
            .map(|a| (*a).clone())
            .unwrap_or_default()
    }

    pub(crate) fn extra_resources_json(&self) -> Vec<Value> {
        self.extras()
            .resources
            .iter()
            .map(|r| json!({ "uri": r.uri, "name": r.name, "description": r.description, "mimeType": r.mime }))
            .collect()
    }

    pub(crate) fn extra_resource_text(&self, uri: &str) -> Option<(String, String)> {
        self.extras()
            .resources
            .iter()
            .find(|r| r.uri == uri)
            .map(|r| (r.mime.clone(), r.text.clone()))
    }

    pub(crate) fn has_prompts(&self) -> bool {
        !self.extras().prompts.is_empty()
    }

    pub(crate) fn prompts_list(&self) -> Value {
        let prompts: Vec<Value> = self
            .extras()
            .prompts
            .iter()
            .map(|p| {
                let args: Vec<Value> = p
                    .arguments
                    .iter()
                    .map(|(n, d, r)| json!({ "name": n, "description": d, "required": r }))
                    .collect();
                json!({ "name": p.name, "description": p.description, "arguments": args })
            })
            .collect();
        json!({ "prompts": prompts })
    }

    pub(crate) fn prompts_get(
        &self,
        caller: &Caller,
        p: &Map<String, Value>,
    ) -> Result<Value, RpcError> {
        if caller.principal.user_id.is_none() {
            return Err(RpcError::new(
                -32001,
                "sign in first: prompts need an authenticated caller",
            ));
        }
        let name = p
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("`name` is required"))?;
        let extras = self.extras();
        let pr = extras
            .prompts
            .iter()
            .find(|x| x.name == name)
            .ok_or_else(|| RpcError::invalid_params(format!("unknown prompt: {name}")))?;
        let given = p.get("arguments").and_then(Value::as_object);
        let mut text = pr.template.clone();
        for (arg, _, required) in &pr.arguments {
            let v = given.and_then(|g| g.get(arg)).and_then(Value::as_str);
            match (v, required) {
                (Some(v), _) => text = text.replace(&format!("{{{arg}}}"), v),
                (None, true) => {
                    return Err(RpcError::invalid_params(format!("missing argument: {arg}")));
                }
                (None, false) => text = text.replace(&format!("{{{arg}}}"), ""),
            }
        }
        Ok(json!({
            "description": pr.description,
            "messages": [{ "role": "user", "content": { "type": "text", "text": text } }],
        }))
    }
}
