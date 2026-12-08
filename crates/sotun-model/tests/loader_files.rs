//! `load_app_files` (an app definition given as text) must behave exactly like `load_app` on the
//! same files, and report located errors for bad input.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sotun_model::{load_app, load_app_files};

fn crm_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../apps/crm")
}

/// Every definition file of an app folder, keyed by its relative path.
fn read_bundle(dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for sub in [
        "",
        "models",
        "views",
        "workflows",
        "reports",
        "notifications",
        "jobs",
    ] {
        let Ok(rd) = std::fs::read_dir(dir.join(sub)) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && p.extension().is_some_and(|x| x == "yaml") {
                let name = p.file_name().unwrap().to_str().unwrap();
                let key = if sub.is_empty() {
                    name.to_string()
                } else {
                    format!("{sub}/{name}")
                };
                out.insert(key, std::fs::read_to_string(&p).unwrap());
            }
        }
    }
    out
}

fn codes(e: &sotun_types::Error) -> Vec<(String, String)> {
    e.errors
        .iter()
        .map(|f| (f.path.clone(), f.code.clone()))
        .collect()
}

#[test]
fn text_bundle_equals_folder() {
    let dir = crm_dir();
    let from_dir = load_app(&dir).expect("crm loads");
    let files = read_bundle(&dir);
    assert!(
        files.keys().any(|k| k.starts_with("models/")),
        "crm has a models folder"
    );
    let from_text = load_app_files(&files, "apps/crm").expect("bundle loads");
    assert_eq!(
        serde_json::to_value(&from_dir).unwrap(),
        serde_json::to_value(&from_text).unwrap()
    );
}

#[test]
fn errors_name_the_file_and_the_key() {
    let mut files = read_bundle(&crm_dir());
    let (k, v) = files
        .iter()
        .find(|(k, _)| k.starts_with("models/"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .unwrap();
    files.insert(k.clone(), format!("{v}\nbogus_key: 1\n"));
    let e = load_app_files(&files, "apps/crm").unwrap_err();
    assert_eq!(e.code, "validation.failed");
    let found = codes(&e);
    assert!(
        found.iter().any(
            |(p, c)| p == &format!("apps/crm/{k}/bogus_key") && c == "definition.unknown_field"
        ),
        "got {found:?}"
    );
}

#[test]
fn missing_app_yaml_and_unknown_files() {
    let mut files = BTreeMap::new();
    files.insert("models/x.yaml".to_string(), "title: X\n".to_string());
    let e = load_app_files(&files, "apps/x").unwrap_err();
    assert_eq!(e.code, "definition.app_missing");

    let mut files = read_bundle(&crm_dir());
    files.insert("../etc/passwd".into(), "x".into());
    files.insert("models/deep/x.yaml".into(), "x".into());
    files.insert("notes.txt".into(), "x".into());
    let e = load_app_files(&files, "apps/crm").unwrap_err();
    let unknown: Vec<_> = e
        .errors
        .iter()
        .filter(|f| f.code == "definition.unknown_file")
        .collect();
    assert_eq!(unknown.len(), 3, "got {:?}", codes(&e));
}

#[test]
fn read_app_files_returns_the_same_bundle_the_loader_reads() {
    let dir = crm_dir();
    let files = sotun_model::read_app_files(&dir).expect("read");
    assert_eq!(files, read_bundle(&dir));
    let a = load_app_files(&files, "apps/crm").expect("load from text");
    assert_eq!(a.app, load_app(&dir).unwrap().app);
}

#[test]
fn the_same_definition_in_yaml_and_yml_is_an_error() {
    let mut files = BTreeMap::new();
    files.insert(
        "app.yaml".to_string(),
        "app: dup\nversion: 0.1.0\ntitle: { en: D }\n".to_string(),
    );
    files.insert(
        "models/a.yaml".to_string(),
        "title: { en: A }\nfields: {}\n".to_string(),
    );
    files.insert(
        "models/a.yml".to_string(),
        "title: { en: A }\nfields: {}\n".to_string(),
    );
    let e = load_app_files(&files, "apps/dup").unwrap_err();
    assert!(
        codes(&e)
            .iter()
            .any(|(p, c)| p == "apps/dup/models/a.yml" && c == "definition.duplicate_file"),
        "{:?}",
        codes(&e)
    );
}
