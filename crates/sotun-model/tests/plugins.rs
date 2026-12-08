//! WASM plugin definitions: the shape, the loader (module bytes) and the validator codes.
mod common;

use sotun_model::{AppDef, PluginDef, validate_app};
use sotun_types::FieldError;

const GOOD: &str = r#"
title: { en: Order guard }
module: guard.wat
reads: [customer]
limits: { fuel: 1000000, timeout_ms: 50, memory_mb: 4, max_reads: 2 }
errors:
  plugin.too_big: { en: Too big, fa: خیلی بزرگ }
hooks:
  - { model: order, on: create, phase: before, run: check, writes: [note] }
  - { model: order, on: place, phase: before, run: on_place }
  - { model: order, on: pay, phase: after, run: audit }
  - { model: order, on: restore, phase: after, run: audit }
  - { model: customer, on: delete, phase: before, run: check }
"#;

fn with_plugin(yaml: &str) -> AppDef {
    let mut app = common::shop();
    let p: PluginDef = serde_yaml::from_str(yaml).expect("plugin yaml parses");
    app.plugins.insert("guard".into(), p);
    app
}

fn errors(app: &AppDef) -> Vec<FieldError> {
    validate_app(app, "shop")
        .err()
        .map(|e| e.errors)
        .unwrap_or_default()
}

fn expect(yaml: &str, code: &str, path_end: &str) {
    let errs = errors(&with_plugin(yaml));
    let hit = errs.iter().find(|e| e.code == code);
    let Some(hit) = hit else {
        panic!(
            "expected `{code}`, got {:?}",
            errs.iter().map(|e| (&e.code, &e.path)).collect::<Vec<_>>()
        );
    };
    assert!(
        hit.path.starts_with("shop/plugins/guard.yaml") && hit.path.ends_with(path_end),
        "path `{}` should end with `{path_end}`",
        hit.path
    );
    assert!(!hit.message.is_empty());
}

#[test]
fn a_good_plugin_validates_and_defaults_apply() {
    let app = with_plugin(GOOD);
    assert_eq!(errors(&app), vec![]);
    let p = &app.plugins["guard"];
    assert_eq!(p.abi, 1);
    assert_eq!(p.limits.fuel(), 1_000_000);
    let minimal: PluginDef = serde_yaml::from_str(
        "module: a.wasm\nhooks: [{model: order, on: create, phase: after, run: x}]",
    )
    .unwrap();
    assert_eq!(minimal.limits.fuel(), 10_000_000);
    assert_eq!(minimal.limits.timeout_ms(), 250);
    assert_eq!(minimal.limits.memory_mb(), 16);
    assert_eq!(minimal.limits.max_reads(), 8);
    assert_eq!(minimal.on_failure, sotun_model::OnFailure::Abort);
}

#[test]
fn unknown_yaml_keys_are_rejected() {
    assert!(serde_yaml::from_str::<PluginDef>("module: a.wasm\nhooks: []\nfoo: 1").is_err());
    assert!(
        serde_yaml::from_str::<PluginDef>(
            "module: a.wasm\nhooks: [{model: order, on: create, phase: during, run: x}]"
        )
        .is_err(),
        "phase must be before or after"
    );
}

#[test]
fn each_mistake_has_a_stable_code_and_path() {
    let h = |extra: &str| format!("module: a.wasm\nhooks:\n  - {{ {extra} }}\n");
    expect(
        &h("model: nope, on: create, phase: before, run: f"),
        "plugin.unknown_model",
        "/hooks/0/model",
    );
    expect(
        &h("model: order, on: frobnicate, phase: before, run: f"),
        "plugin.unknown_event",
        "/hooks/0/on",
    );
    expect(
        &h("model: tag, on: restore, phase: before, run: f"),
        "plugin.unknown_event",
        "/hooks/0/on",
    );
    expect(
        &h("model: order, on: list, phase: before, run: f"),
        "plugin.unknown_event",
        "/hooks/0/on",
    );
    expect(
        &h("model: order, on: create, phase: before, run: 1bad"),
        "plugin.bad_export",
        "/hooks/0/run",
    );
    expect(
        &h("model: order, on: create, phase: after, run: f, writes: [note]"),
        "plugin.writes_after",
        "/hooks/0/writes",
    );
    expect(
        &h("model: order, on: delete, phase: before, run: f, writes: [note]"),
        "plugin.writes_unsupported",
        "/hooks/0/writes",
    );
    expect(
        &h("model: order, on: create, phase: before, run: f, writes: [nope]"),
        "plugin.unknown_field",
        "/hooks/0/writes/0",
    );
    expect(
        &h("model: order, on: create, phase: before, run: f, writes: [id]"),
        "plugin.unknown_field",
        "/hooks/0/writes/0",
    );
    expect(
        &h("model: order, on: create, phase: before, run: f, writes: [label]"),
        "plugin.field_not_writable",
        "/hooks/0/writes/0",
    );
    expect(
        &h("model: order, on: create, phase: before, run: f, writes: [total]"),
        "plugin.field_not_writable",
        "/hooks/0/writes/0",
    );
    expect(
        &h("model: order, on: create, phase: before, run: f, writes: [status]"),
        "plugin.field_not_writable",
        "/hooks/0/writes/0",
    );
    expect(
        &h("model: order, on: create, phase: before, run: f, writes: [note, note]"),
        "plugin.duplicate_write",
        "/hooks/0/writes/1",
    );
    expect(
        "module: a.wasm\nhooks:\n  - { model: order, on: create, phase: after, run: f }\n  - { model: order, on: create, phase: after, run: f }\n",
        "plugin.duplicate_hook",
        "/hooks/1",
    );
    expect("module: a.wasm\nhooks: []\n", "plugin.no_hooks", "/hooks");
}

#[test]
fn module_abi_limit_read_and_error_checks() {
    let one = "hooks: [{ model: order, on: create, phase: after, run: f }]";
    expect(
        &format!("module: ../x.wasm\n{one}"),
        "plugin.bad_module_path",
        "/module",
    );
    expect(
        &format!("module: /etc/x.wasm\n{one}"),
        "plugin.bad_module_path",
        "/module",
    );
    expect(
        &format!("module: x.exe\n{one}"),
        "plugin.bad_module_path",
        "/module",
    );
    expect(
        &format!("module: x.wasm\nabi: 2\n{one}"),
        "plugin.bad_abi",
        "/abi",
    );
    expect(
        &format!("module: x.wasm\nlimits: {{ fuel: 0 }}\n{one}"),
        "plugin.bad_limit",
        "/limits/fuel",
    );
    expect(
        &format!("module: x.wasm\nlimits: {{ fuel: 2000000000 }}\n{one}"),
        "plugin.bad_limit",
        "/limits/fuel",
    );
    expect(
        &format!("module: x.wasm\nlimits: {{ timeout_ms: 60000 }}\n{one}"),
        "plugin.bad_limit",
        "/limits/timeout_ms",
    );
    expect(
        &format!("module: x.wasm\nlimits: {{ memory_mb: 1024 }}\n{one}"),
        "plugin.bad_limit",
        "/limits/memory_mb",
    );
    expect(
        &format!("module: x.wasm\nlimits: {{ max_reads: 101 }}\n{one}"),
        "plugin.bad_limit",
        "/limits/max_reads",
    );
    expect(
        &format!("module: x.wasm\nreads: [nope]\n{one}"),
        "plugin.unknown_model",
        "/reads/0",
    );
    expect(
        &format!("module: x.wasm\nreads: [order, order]\n{one}"),
        "plugin.duplicate_read",
        "/reads/1",
    );
    expect(
        &format!("module: x.wasm\nerrors: {{ too_big: x }}\n{one}"),
        "plugin.bad_error_code",
        "/errors/too_big",
    );
    expect(
        &format!("module: x.wasm\nerrors: {{ plugin.Big: x }}\n{one}"),
        "plugin.bad_error_code",
        "/errors/plugin.Big",
    );
    expect(
        &format!("module: x.wasm\nerrors: {{ plugin.big: '' }}\n{one}"),
        "plugin.empty_message",
        "/errors/plugin.big",
    );
}

#[test]
fn the_loader_reads_plugin_files_and_module_bytes() {
    let root = std::env::temp_dir().join(format!("sotun-plug-{}", std::process::id()));
    let app_dir = root.join("shop");
    let _ = std::fs::remove_dir_all(&root);
    copy_dir(&common::fixtures().join("shop"), &app_dir);
    std::fs::create_dir_all(app_dir.join("plugins")).unwrap();
    std::fs::write(app_dir.join("plugins/guard.yaml"), GOOD).unwrap();
    std::fs::write(app_dir.join("plugins/guard.wat"), "(module)").unwrap();
    let app = sotun_model::load_app(&app_dir).expect("loads");
    assert_eq!(app.plugins.len(), 1);
    assert_eq!(
        app.plugins["guard"].wasm.as_deref().map(Vec::as_slice),
        Some(&b"(module)"[..])
    );

    // a missing module is reported at the module path
    std::fs::remove_file(app_dir.join("plugins/guard.wat")).unwrap();
    let err = sotun_model::load_app(&app_dir).expect_err("module is gone");
    assert!(
        err.errors
            .iter()
            .any(|e| e.code == "plugin.module_missing"
                && e.path.ends_with("plugins/guard.yaml/module")),
        "{:?}",
        err.errors
    );

    // a bad yaml shape is located like every other definition file
    std::fs::write(
        app_dir.join("plugins/guard.yaml"),
        "module: a.wasm\nhooks: []\nbogus: 1\n",
    )
    .unwrap();
    let err = sotun_model::load_app(&app_dir).expect_err("unknown key");
    assert!(
        err.errors
            .iter()
            .any(|e| e.path.contains("plugins/guard.yaml"))
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn a_module_symlink_cannot_leave_the_plugins_folder() {
    let root = std::env::temp_dir().join(format!("sotun-plug-link-{}", std::process::id()));
    let app_dir = root.join("shop");
    let _ = std::fs::remove_dir_all(&root);
    copy_dir(&common::fixtures().join("shop"), &app_dir);
    std::fs::create_dir_all(app_dir.join("plugins")).unwrap();
    std::fs::write(app_dir.join("plugins/guard.yaml"), GOOD).unwrap();
    // a file outside plugins/ that a symlink inside it points at
    std::fs::write(root.join("secret.wat"), "(module)").unwrap();
    std::os::unix::fs::symlink(root.join("secret.wat"), app_dir.join("plugins/guard.wat")).unwrap();
    let err = sotun_model::load_app(&app_dir).expect_err("escapes the folder");
    assert!(
        err.errors
            .iter()
            .any(|e| e.code == "plugin.module_invalid_path"
                && e.path.ends_with("plugins/guard.yaml/module")),
        "{:?}",
        err.errors
    );
    // a symlink that stays inside plugins/ is fine
    std::fs::remove_file(app_dir.join("plugins/guard.wat")).unwrap();
    std::fs::write(app_dir.join("plugins/real.wat"), "(module)").unwrap();
    std::os::unix::fs::symlink("real.wat", app_dir.join("plugins/guard.wat")).unwrap();
    sotun_model::load_app(&app_dir).expect("an inside link loads");
    let _ = std::fs::remove_dir_all(&root);
}
#[test]
fn an_oversized_module_is_refused_without_reading_it_all() {
    let root = std::env::temp_dir().join(format!("sotun-plug-big-{}", std::process::id()));
    let app_dir = root.join("shop");
    let _ = std::fs::remove_dir_all(&root);
    copy_dir(&common::fixtures().join("shop"), &app_dir);
    std::fs::create_dir_all(app_dir.join("plugins")).unwrap();
    std::fs::write(app_dir.join("plugins/guard.yaml"), GOOD).unwrap();
    let big = vec![b' '; sotun_model::plugin::MAX_MODULE_BYTES as usize + 1];
    std::fs::write(app_dir.join("plugins/guard.wat"), big).unwrap();
    let err = sotun_model::load_app(&app_dir).expect_err("too large");
    assert!(
        err.errors
            .iter()
            .any(|e| e.code == "plugin.module_too_large"),
        "{:?}",
        err.errors
    );
    let _ = std::fs::remove_dir_all(&root);
}
fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let t = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), t).unwrap();
        }
    }
}
