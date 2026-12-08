//! SEC-4: the `fields` and `when` of a rule are checked at load time, so a typo can never turn
//! into an unrestricted rule at run time.
use sotun_authz::PolicySet;

fn load(rule_tail: &str) -> Result<PolicySet, sotun_types::Error> {
    let src = format!(
        "permit:\n  - roles: [member]\n    capabilities: [crm.lead.list]\n    {rule_tail}\n"
    );
    PolicySet::from_yaml(&src, "policies.yaml")
}

fn codes(rule_tail: &str) -> Vec<(String, String)> {
    match load(rule_tail) {
        Ok(_) => vec![],
        Err(e) => e.errors.into_iter().map(|f| (f.code, f.path)).collect(),
    }
}

#[test]
fn malformed_fields_are_rejected_at_load() {
    for bad in [
        "fields: { raed: [a] }",
        "fields: \"a\"",
        "fields: 5",
        "fields: { read: \"a\" }",
        "fields: { deny: [a], write: [1] }",
        "fields: [a, 1]",
        "fields: {}",
        "fields: { allow: null }",
    ] {
        let c = codes(bad);
        assert!(
            c.iter().any(|(code, path)| code == "policy.invalid_fields"
                && path == "policies.yaml/permit/0/fields"),
            "`{bad}` must be rejected with policy.invalid_fields at the rule, got {c:?}"
        );
    }
}

#[test]
fn malformed_when_is_rejected_at_load() {
    for bad in [
        "when: 5",
        "when: \"owner\"",
        "when: [a]",
        "when: { status: { eq: open, bogus: 1 } }",
        "when: { field: status, op: zzz, value: open }",
    ] {
        let c = codes(bad);
        assert!(
            c.iter().any(|(code, path)| code == "policy.invalid_when"
                && path == "policies.yaml/permit/0/when"),
            "`{bad}` must be rejected with policy.invalid_when at the rule, got {c:?}"
        );
    }
}

#[test]
fn forbid_rules_are_checked_too() {
    let e = PolicySet::from_yaml(
        "forbid:\n  - roles: [x]\n    capabilities: [a.b.c]\n    fields: { raed: [a] }\n",
        "p.yaml",
    )
    .unwrap_err();
    assert!(
        e.errors
            .iter()
            .any(|f| f.code == "policy.invalid_fields" && f.path == "p.yaml/forbid/0/fields")
    );
}

#[test]
fn valid_shapes_load() {
    for ok in [
        "",
        "fields: null",
        "fields: [a, b]",
        "fields: []",
        "fields: { allow: [a, b] }",
        "fields: { deny: [secret] }",
        "fields: { read: [a], write: [] }",
        "fields: { allow: [a], deny: [b], read: [a], write: [a] }",
        "when: { owner: true }",
        "when: { owner: false }",
        "when: { status: { eq: open } }",
        "when: { or: [ { created_by: { eq: $user } }, { status: { eq: open } } ] }",
        "when: { owner: true }\n    fields: { deny: [secret] }",
    ] {
        let r = load(ok);
        assert!(r.is_ok(), "`{ok}` must load, got {:?}", r.err());
    }
}
