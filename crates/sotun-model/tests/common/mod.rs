//! Shared helpers for the model tests.
#![allow(dead_code)]
use std::path::PathBuf;

use sotun_model::AppDef;

/// Folder that holds the fixture apps (`apps/shop`).
pub fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/apps")
}

/// The `shop` fixture app, loaded and validated.
pub fn shop() -> AppDef {
    let dir = fixtures().join("shop");
    let app = sotun_model::load_app(&dir).expect("load shop fixture");
    sotun_model::validate_app(&app, "shop").expect("shop fixture is valid");
    app
}

/// Build an app from inline YAML (no validation).
pub fn app_from_yaml(src: &str) -> AppDef {
    serde_yaml::from_str(src).expect("test yaml parses")
}
