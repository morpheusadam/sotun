//! SEC-5a: an app's policy file may only name its own capabilities.
use std::path::{Path, PathBuf};

use sotun_server::load_apps;

fn apps_dir(app: &str, policies: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("sotun-lint-{}", uuid::Uuid::new_v4().simple()));
    let dir = root.join(app);
    std::fs::create_dir_all(dir.join("models")).unwrap();
    std::fs::write(
        dir.join("app.yaml"),
        format!("app: {app}\nversion: 0.1.0\ntitle: {app}\n"),
    )
    .unwrap();
    std::fs::write(
        dir.join("models/item.yaml"),
        "title: Item\ntitle_plural: Items\ndisplay: name\nfields:\n  name: { type: string }\n",
    )
    .unwrap();
    std::fs::write(dir.join("policies.yaml"), policies).unwrap();
    root
}

fn rejected(policies: &str) -> sotun_types::Error {
    let root = apps_dir("shopx", policies);
    load_apps(&root).expect_err("a foreign capability must be rejected")
}

fn assert_foreign(e: &sotun_types::Error, pattern: &str) {
    assert_eq!(e.code, "validation.failed", "{e:?}");
    assert!(
        e.errors
            .iter()
            .any(|f| f.code == "policy.foreign_capability"
                && f.message.contains(pattern)
                && f.path.contains("policies.yaml")),
        "names the file and `{pattern}`: {e:?}"
    );
}

#[test]
fn platform_wildcard_is_rejected() {
    let e = rejected("permit:\n  - roles: [member]\n    capabilities: [\"sotun.*\"]\n");
    assert_foreign(&e, "sotun.*");
}

#[test]
fn bare_star_is_rejected() {
    let e = rejected("permit:\n  - roles: [member]\n    capabilities: [\"*\"]\n");
    assert_foreign(&e, "`*`");
}

#[test]
fn another_apps_pattern_is_rejected_in_permit_and_forbid() {
    let e = rejected(
        "permit:\n  - roles: [member]\n    capabilities: [\"shopx.item.get\", \"crm.lead.*\"]\n",
    );
    assert_foreign(&e, "crm.lead.*");
    let e = rejected("forbid:\n  - roles: [member]\n    capabilities: [\"sotun.tenant.*\"]\n");
    assert_foreign(&e, "sotun.tenant.*");
}

#[test]
fn an_app_prefix_that_only_looks_similar_is_rejected() {
    // `shopx2.*` shares the text prefix `shopx` but is another app
    let e = rejected("permit:\n  - roles: [member]\n    capabilities: [\"shopx2.item.get\"]\n");
    assert_foreign(&e, "shopx2.item.get");
}

#[test]
fn own_capabilities_load() {
    let root = apps_dir(
        "shopx",
        "permit:\n  - roles: [member]\n    capabilities: [\"shopx.item.get\", \"shopx.*.list\", \"shopx.*\"]\nforbid:\n  - roles: [member]\n    capabilities: [\"shopx.*.delete\"]\n",
    );
    let (apps, _) = load_apps(&root).expect("own capabilities are fine");
    assert_eq!(apps.len(), 1);
}

#[test]
fn the_shipped_apps_load() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps");
    let (apps, _) = load_apps(&dir).expect("shipped apps pass the policy lint");
    let mut names: Vec<_> = apps.iter().map(|a| a.app.clone()).collect();
    names.sort();
    for want in ["accounting", "crm", "portal"] {
        assert!(
            names.iter().any(|n| n == want),
            "{want} is loaded: {names:?}"
        );
    }
}

#[test]
fn an_app_may_grant_file_upload_and_nothing_else_of_files() {
    let root = apps_dir(
        "shopx",
        "permit:
  - roles: [member]
    capabilities: [\"files.file.upload\"]
",
    );
    load_apps(&root).expect("files.file.upload is grantable by an app");
    let e = rejected(
        "permit:
  - roles: [member]
    capabilities: [\"files.file.download\"]
",
    );
    assert_foreign(&e, "files.file.download");
    let e = rejected(
        "permit:
  - roles: [member]
    capabilities: [\"files.*\"]
",
    );
    assert_foreign(&e, "files.*");
}
