//! Shared helpers for the store tests.
#![allow(dead_code)]
use std::path::PathBuf;

use sotun_model::AppDef;
use sotun_store::Catalog;

/// The `shop` fixture app lives in the model crate and is shared by every crate's tests.
pub fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../sotun-model/tests/fixtures/apps")
}

pub fn shop() -> AppDef {
    let dir = fixtures().join("shop");
    let app = sotun_model::load_app(&dir).expect("load shop fixture");
    sotun_model::validate_app(&app, "shop").expect("shop fixture is valid");
    app
}

pub fn catalog() -> Catalog {
    Catalog::new(vec![shop()])
}
