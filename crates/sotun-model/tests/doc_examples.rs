//! The app examples in the agent guides must load and validate as written, so an agent that copies
//! one gets `ok: true` from `sotun.app.draft` (they once showed a model without its required
//! `title`, D-FV-1).
use std::collections::BTreeMap;
use std::path::PathBuf;

use sotun_model::{load_app_files, validate_app, validate_apps};

fn doc(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs")
        .join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Bodies of the fenced blocks of one language, in order.
fn blocks<'a>(text: &'a str, lang: &str) -> Vec<&'a str> {
    let open = format!("```{lang}\n");
    let mut out = vec![];
    let mut rest = text;
    while let Some(i) = rest.find(&open) {
        let body = &rest[i + open.len()..];
        let end = body.find("\n```").expect("closed fence");
        out.push(&body[..=end]);
        rest = &body[end + 4..];
    }
    out
}

fn must_load(files: &BTreeMap<String, String>, what: &str) {
    let app = load_app_files(files, "apps/notes").unwrap_or_else(|e| panic!("{what}: {e:?}"));
    validate_app(&app, "apps/notes").unwrap_or_else(|e| panic!("{what}: {e:?}"));
    validate_apps(std::slice::from_ref(&app)).unwrap_or_else(|e| panic!("{what}: {e:?}"));
}

const GUIDES: [&str; 2] = ["AI-AGENTS.md", "fa/AI-AGENTS.md"];

#[test]
fn files_example_loads() {
    for rel in GUIDES {
        let text = doc(rel);
        let json = blocks(&text, "json")
            .into_iter()
            .find(|b| b.contains("\"files\""))
            .unwrap_or_else(|| panic!("{rel}: no files example"));
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        let files: BTreeMap<String, String> = serde_json::from_value(v["files"].clone()).unwrap();
        must_load(&files, rel);
    }
}

#[test]
fn cheat_sheet_loads() {
    for rel in GUIDES {
        let text = doc(rel);
        let yaml = blocks(&text, "yaml");
        let pick = |head: &str| {
            yaml.iter()
                .find(|b| b.starts_with(head))
                .unwrap_or_else(|| panic!("{rel}: no `{head}` block"))
                .to_string()
        };
        let files = BTreeMap::from([
            ("app.yaml".to_string(), pick("# app.yaml")),
            ("policies.yaml".to_string(), pick("# policies.yaml")),
        ]);
        must_load(&files, rel);
    }
}
