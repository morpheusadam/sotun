//! `sotun validate` compiles plugin modules, so a broken one is caught before `serve`.
use std::path::{Path, PathBuf};
use std::process::Command;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../sotun-server/tests/fixtures/plugapps/plugdemo")
}

fn validate(dir: &Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_sotun"))
        .arg("validate")
        .arg(dir)
        .env_remove("SOTUN_WASM_BACKEND")
        .output()
        .expect("run sotun");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

#[test]
fn a_good_plugin_app_validates() {
    let (ok, text) = validate(&fixture());
    assert!(ok, "{text}");
    assert!(text.contains("plugdemo"), "{text}");
}

#[test]
fn a_module_that_does_not_compile_is_reported_with_its_path() {
    let dir = std::env::temp_dir().join(format!("sotun-cli-plugin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("plugins")).unwrap();
    for f in ["app.yaml", "policies.yaml"] {
        std::fs::copy(fixture().join(f), dir.join(f)).unwrap();
    }
    for e in std::fs::read_dir(fixture().join("plugins")).unwrap() {
        let p = e.unwrap().path();
        std::fs::copy(&p, dir.join("plugins").join(p.file_name().unwrap())).unwrap();
    }
    std::fs::write(dir.join("plugins/guard.wat"), "(module (func").unwrap();
    let (ok, text) = validate(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!ok, "{text}");
    assert!(text.contains("plugin.module_invalid"), "{text}");
    assert!(text.contains("plugins/guard.yaml/module"), "{text}");
}
