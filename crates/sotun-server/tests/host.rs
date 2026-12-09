//! `AppHost` (G8): validate without a database, required capabilities, policy prefix lint.

use sotun_server::host::{AppHost, PluginPolicies};

fn host(policies: Vec<PluginPolicies>, required: Vec<String>) -> AppHost {
    AppHost {
        name: "hosttest",
        apps_dir: concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps").into(),
        policies,
        required_capabilities: required,
        forbid_wasm_plugins: true,
        extend: Box::new(|b, _| Ok(b)),
    }
}

#[tokio::test]
async fn validate_builds_the_kernel_without_a_database() {
    let h = host(vec![], vec![]);
    let cfg = h.validate_config().unwrap();
    let v = h.validate(&cfg).await.unwrap();
    assert!(v["plugins"].as_u64().unwrap() >= 2);
}

#[tokio::test]
async fn missing_required_capability_is_reported() {
    let h = host(vec![], vec!["nope.never.exists".into()]);
    let cfg = h.validate_config().unwrap();
    let err = h.validate(&cfg).await.unwrap_err();
    assert!(format!("{:?}", err).contains("nope.never.exists"));
}

#[test]
fn plugin_policy_with_a_foreign_capability_is_refused() {
    let yaml = "permit:\n  - roles: [owner]\n    capabilities: [other.thing.*]\n";
    let h = host(
        vec![PluginPolicies {
            file: "crates/x/policies.yaml".into(),
            yaml,
            prefix: Some("x".into()),
        }],
        vec![],
    );
    let cfg = h.validate_config().unwrap();
    let err = h.load_definitions(&cfg).unwrap_err();
    assert!(format!("{:?}", err).contains("policy.foreign_capability"));
}
