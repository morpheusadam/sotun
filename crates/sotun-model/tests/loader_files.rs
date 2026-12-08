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

/// Plugin definitions are part of the text bundle; their binary modules are not, and
/// `load_plugin_modules` fills them from the app folder exactly as `load_app` does.
#[test]
fn plugins_travel_as_text_and_modules_come_from_the_folder() {
    let dir = std::env::temp_dir().join(format!("sotun-loader-plugins-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("plugins")).unwrap();
    std::fs::write(
        dir.join("app.yaml"),
        "app: shop\nversion: 0.1.0\ntitle: Shop\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("plugins/guard.yaml"),
        "module: guard.wat\nhooks:\n  - { model: order, on: create, phase: before, run: check }\n",
    )
    .unwrap();
    std::fs::write(dir.join("plugins/guard.wat"), "(module)").unwrap();

    let files = sotun_model::read_app_files(&dir).expect("read");
    assert!(files.contains_key("plugins/guard.yaml"));
    assert!(
        !files.keys().any(|k| k.ends_with(".wat")),
        "modules are not text definitions"
    );

    let from_disk = load_app(&dir).expect("folder loads");
    let mut from_text = load_app_files(&files, "apps/shop").expect("bundle loads");
    assert!(from_text.plugins["guard"].wasm.is_none());
    sotun_model::load_plugin_modules(&mut from_text, &dir, "apps/shop").expect("modules");
    assert_eq!(
        from_text.plugins["guard"].wasm.as_deref(),
        from_disk.plugins["guard"].wasm.as_deref()
    );
    assert_eq!(
        from_text.plugins["guard"]
            .wasm
            .as_deref()
            .map(Vec::as_slice),
        Some(&b"(module)"[..])
    );

    std::fs::remove_file(dir.join("plugins/guard.wat")).unwrap();
    let mut again = load_app_files(&files, "apps/shop").unwrap();
    let e = sotun_model::load_plugin_modules(&mut again, &dir, "apps/shop").unwrap_err();
    assert_eq!(
        codes(&e),
        vec![(
            "apps/shop/plugins/guard.yaml/module".to_string(),
            "plugin.module_missing".to_string()
        )]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nested_typos_keep_the_did_you_mean_hint() {
    // serde_yaml prefixes a nested error with its dotted path (`models.note.fields.title.type: ...`);
    // the loader must still classify it (D-FV-1).
    let app = |field: &str| {
        format!(
            "app: notes\nversion: 0.1.0\ntitle: {{ en: Notes }}\nmodels:\n  note:\n    title: {{ en: Note }}\n    fields:\n      title: {field}\n"
        )
    };
    let only = |text: String| {
        let files = BTreeMap::from([("app.yaml".to_string(), text)]);
        let e = load_app_files(&files, "apps/notes").unwrap_err();
        assert_eq!(e.errors.len(), 1, "{:?}", e.errors);
        e.errors[0].clone()
    };

    let f = only(app("{ type: strng }"));
    assert_eq!(f.code, "definition.unknown_type");
    assert_eq!(f.path, "apps/notes/app.yaml/models/note/fields/title/type");
    assert_eq!(f.hint.as_deref(), Some("did you mean `string`?"));

    let f = only(app("{ type: string, requird: true }"));
    assert_eq!(f.code, "definition.unknown_field");
    assert_eq!(
        f.path,
        "apps/notes/app.yaml/models/note/fields/title/requird"
    );
    assert_eq!(f.hint.as_deref(), Some("did you mean `required`?"));

    let f = only(app("[string]"));
    assert_eq!(f.code, "definition.wrong_type");

    let f = only(
        "app: notes\nversion: 0.1.0\ntitle: { en: Notes }\nmodels:\n  note:\n    fields:\n      title: { type: string }\n"
            .to_string(),
    );
    assert_eq!(f.code, "definition.missing_field");
    assert_eq!(f.path, "apps/notes/app.yaml/models/note/title");
    assert_eq!(f.hint.as_deref(), Some("add `title:`"));

    // the same inside a model file
    let files = BTreeMap::from([
        (
            "app.yaml".to_string(),
            "app: notes\nversion: 0.1.0\ntitle: { en: Notes }\n".to_string(),
        ),
        (
            "models/note.yaml".to_string(),
            "title: { en: Note }\nfields:\n  title: { type: strng }\n".to_string(),
        ),
    ]);
    let e = load_app_files(&files, "apps/notes").unwrap_err();
    let f = &e.errors[0];
    assert_eq!(
        (f.path.as_str(), f.code.as_str(), f.hint.as_deref()),
        (
            "apps/notes/models/note.yaml/fields/title/type",
            "definition.unknown_type",
            Some("did you mean `string`?")
        ),
        "{:?}",
        e.errors
    );
    assert!(f.message.ends_with("(line 3)"), "{}", f.message);
}
