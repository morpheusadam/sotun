//! `llm/<task>.yaml`: one task = one capability `<app>.llm.<task>`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::error::{LlmError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    String,
    Number,
    Integer,
    Boolean,
    Array,
    Object,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputField {
    #[serde(rename = "type")]
    pub ty: FieldType,
    #[serde(default = "yes")]
    pub required: bool,
    /// Personal data. A sensitive field can never be bound to a task (see [`Task::check`]).
    #[serde(default)]
    pub sensitive: bool,
    /// Optional `entity.field` this input is filled from (checked against the sensitive list).
    #[serde(default)]
    pub bind: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Prompt {
    pub en: String,
    pub fa: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub app: String,
    pub task: String,
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub description: String,
    pub input: BTreeMap<String, InputField>,
    pub output_schema: Value,
    pub prompt: Prompt,
    #[serde(default = "temp")]
    pub temperature: f32,
    pub max_tokens: u32,
    #[serde(default = "week")]
    pub cache_ttl_days: u32,
    pub fallback_output: Value,
    /// Every number in the output must appear in the input (default on).
    #[serde(default = "yes")]
    pub number_guard: bool,
    /// Output keys exempt from the number guard (for example a model-made `confidence`).
    #[serde(default)]
    pub number_guard_skip: Vec<String>,
}

fn yes() -> bool {
    true
}
fn one() -> u32 {
    1
}
fn temp() -> f32 {
    0.2
}
fn week() -> u32 {
    7
}

impl Task {
    /// Capability id: `<app>.llm.<task>`.
    pub fn capability(&self) -> String {
        format!("{}.llm.{}", self.app, self.task)
    }

    pub fn system_prompt(&self, lang: &str) -> &str {
        if lang == "en" {
            &self.prompt.en
        } else {
            &self.prompt.fa
        }
    }

    /// Every problem with the task definition itself, never just the first.
    /// `sensitive_binds` lists `entity.field` names the app marked sensitive.
    pub fn check(&self, sensitive_binds: &BTreeSet<String>) -> Vec<String> {
        let mut errs = Vec::new();
        let cap = self.capability();
        for (name, f) in &self.input {
            if f.sensitive {
                errs.push(format!(
                    "{cap}: input `{name}` is sensitive and can never bind to an LLM task"
                ));
            }
            if let Some(b) = &f.bind
                && sensitive_binds.contains(b)
            {
                errs.push(format!(
                    "{cap}: input `{name}` binds to sensitive field `{b}`"
                ));
            }
        }
        match crate::schema::compile(&self.output_schema) {
            Err(e) => errs.push(format!("{cap}: output_schema is invalid: {e}")),
            Ok(v) => {
                for e in crate::schema::errors(&v, &self.fallback_output) {
                    errs.push(format!("{cap}: fallback_output breaks output_schema: {e}"));
                }
            }
        }
        if self.max_tokens == 0 {
            errs.push(format!("{cap}: max_tokens must be > 0"));
        }
        if self.prompt.en.trim().is_empty() || self.prompt.fa.trim().is_empty() {
            errs.push(format!("{cap}: prompt needs both en and fa"));
        }
        errs
    }

    /// Validate a caller's input. Unknown fields are rejected so nothing unplanned leaves the server.
    pub fn validate_input(&self, input: &Value) -> std::result::Result<(), String> {
        let obj = input.as_object().ok_or("input must be an object")?;
        for k in obj.keys() {
            if !self.input.contains_key(k) {
                return Err(format!("unknown input field `{k}`"));
            }
        }
        for (name, f) in &self.input {
            match obj.get(name) {
                None | Some(Value::Null) if f.required => {
                    return Err(format!("missing input field `{name}`"));
                }
                None | Some(Value::Null) => {}
                Some(v) => {
                    let ok = match f.ty {
                        FieldType::String => v.is_string(),
                        FieldType::Number => v.is_number(),
                        FieldType::Integer => v.is_i64() || v.is_u64(),
                        FieldType::Boolean => v.is_boolean(),
                        FieldType::Array => v.is_array(),
                        FieldType::Object => v.is_object(),
                    };
                    if !ok {
                        return Err(format!("input field `{name}` has the wrong type"));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Load every `*.yaml` in `dir` (the `llm/` folder of an app).
pub fn load_dir(dir: &Path) -> Result<Vec<Task>> {
    let mut out = Vec::new();
    let mut files: Vec<_> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| matches!(p.extension().and_then(|s| s.to_str()), Some("yaml" | "yml")))
        .collect();
    files.sort();
    for p in files {
        let file = p.display().to_string();
        let text = std::fs::read_to_string(&p)?;
        let t: Task = serde_yaml::from_str(&text).map_err(|e| LlmError::TaskFile {
            file: file.clone(),
            msg: e.to_string(),
        })?;
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        if stem != t.task {
            return Err(LlmError::TaskFile {
                file,
                msg: format!("file name must match task `{}`", t.task),
            });
        }
        out.push(t);
    }
    Ok(out)
}
