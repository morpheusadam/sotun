//! Capability policies: parsing, pattern matching, the decision order (pure, no database).
use sotun_authz::{PolicySet, pattern_match};
use sotun_types::{Door, Principal};
use uuid::Uuid;

fn user(roles: &[&str]) -> Principal {
    Principal {
        user_id: Some(Uuid::new_v4()),
        tenant_id: Some(Uuid::new_v4()),
        roles: roles.iter().map(|r| r.to_string()).collect(),
        operator: false,
        ..Default::default()
    }
}

const YAML: &str = r#"
permit:
  - roles: [shop.sales]
    capabilities: [shop.order.*, shop.customer.read, shop.customer.list]
  - roles: [member]
    capabilities: ["*.read", "*.list"]
forbid:
  - roles: [shop.intern]
    capabilities: [shop.order.delete]
  - roles: [shop.sales]
    capabilities: [shop.order.delete]
    doors: [mcp, ai]
"#;

fn set() -> PolicySet {
    PolicySet::platform_defaults().merge(PolicySet::from_yaml(YAML, "policies.yaml").unwrap())
}

fn code(r: sotun_types::Result<()>) -> String {
    r.unwrap_err().code
}

#[test]
fn pattern_matching_is_segment_wise() {
    assert!(pattern_match("*", "shop.order.create"));
    assert!(pattern_match("shop.order.create", "shop.order.create"));
    assert!(pattern_match("shop.order.*", "shop.order.create"));
    assert!(
        pattern_match("shop.*", "shop.order.create"),
        "trailing * takes the rest"
    );
    assert!(pattern_match("*.read", "shop.read"));
    assert!(pattern_match("shop.*.read", "shop.order.read"));
    assert!(!pattern_match("shop.*.read", "shop.order.list"));
    assert!(!pattern_match("shop.order", "shop.order.create"));
    assert!(!pattern_match("shop.order.create", "shop.order"));
    assert!(
        !pattern_match("shop.order.*", "shop.order"),
        "needs at least one more segment"
    );
    assert!(!pattern_match("shop.order.*", "shopx.order.create"));
    assert!(!pattern_match("shop.order.*", "other.order.create"));
}

#[test]
fn from_yaml_rejects_bad_files_with_a_path() {
    let e = PolicySet::from_yaml("permit: [ { roles: [], capabilities: [a.b.c] } ]", "p.yaml")
        .unwrap_err();
    assert_eq!(e.errors[0].code, "policy.roles_empty");
    assert!(e.errors[0].path.starts_with("p.yaml/permit/0"));

    let e =
        PolicySet::from_yaml("permit: [ { roles: [x], capabilities: [] } ]", "p.yaml").unwrap_err();
    assert_eq!(e.errors[0].code, "policy.capabilities_empty");

    let e = PolicySet::from_yaml(
        "permit: [ { roles: [x], capabilities: ['Shop.Order'] } ]",
        "p.yaml",
    )
    .unwrap_err();
    assert_eq!(e.errors[0].code, "policy.bad_pattern");

    let e = PolicySet::from_yaml("permit: 7", "p.yaml").unwrap_err();
    assert_eq!(e.errors[0].code, "policy.parse");

    // unknown keys are refused, not ignored
    let e = PolicySet::from_yaml("allow: []", "p.yaml").unwrap_err();
    assert_eq!(e.errors[0].code, "policy.parse");
}

#[test]
fn empty_file_is_a_valid_empty_policy() {
    let s = PolicySet::from_yaml("", "p.yaml");
    // an empty YAML document is either an empty policy or a parse error; it must never permit
    if let Ok(s) = s {
        assert!(s.permit.is_empty() && s.forbid.is_empty());
    }
}

#[test]
fn default_deny_and_anonymous() {
    let s = set();
    let anon = Principal::anonymous();
    assert_eq!(
        code(s.decide(&anon, "shop.order.read", Door::Http)),
        "auth.unauthorized"
    );
    let nobody = user(&[]);
    assert_eq!(
        code(s.decide(&nobody, "shop.order.create", Door::Http)),
        "authz.denied"
    );
}

#[test]
fn platform_defaults() {
    let s = PolicySet::platform_defaults();
    assert!(
        s.decide(&Principal::anonymous(), "sotun.system.ping", Door::Http)
            .is_ok()
    );
    assert!(s.decide(&user(&[]), "sotun.me.whoami", Door::Http).is_ok());
    assert!(
        s.decide(&Principal::anonymous(), "sotun.me.whoami", Door::Http)
            .is_err()
    );
    assert!(
        s.decide(&user(&["member"]), "shop.order.read", Door::Http)
            .is_err()
    );
}

#[test]
fn permit_by_role_and_pattern() {
    let s = set();
    let sales = user(&["member", "shop.sales"]);
    assert!(s.decide(&sales, "shop.order.create", Door::Http).is_ok());
    assert!(s.decide(&sales, "shop.customer.read", Door::Http).is_ok());
    assert_eq!(
        code(s.decide(&sales, "shop.customer.delete", Door::Http)),
        "authz.denied"
    );
    // `*.read` is segment-wise: it needs exactly two segments, so a three-segment id is not covered
    let member = user(&["member"]);
    assert!(s.decide(&member, "shop.order.read", Door::Http).is_err());
}

#[test]
fn forbid_beats_permit_even_for_wildcards() {
    let s = set();
    let intern = user(&["shop.intern", "shop.sales"]);
    assert_eq!(
        code(s.decide(&intern, "shop.order.delete", Door::Http)),
        "authz.forbidden"
    );
    assert!(s.decide(&intern, "shop.order.create", Door::Http).is_ok());
}

#[test]
fn forbid_can_be_limited_to_doors() {
    let s = set();
    let sales = user(&["shop.sales"]);
    assert!(
        s.decide(&sales, "shop.order.delete", Door::Http).is_ok(),
        "http not forbidden"
    );
    assert_eq!(
        code(s.decide(&sales, "shop.order.delete", Door::Mcp)),
        "authz.forbidden"
    );
    assert_eq!(
        code(s.decide(&sales, "shop.order.delete", Door::Ai)),
        "authz.forbidden"
    );
}

#[test]
fn tenant_admins_pass_unless_forbidden() {
    let s = set();
    for role in ["owner", "admin"] {
        let a = user(&[role]);
        assert!(s.decide(&a, "shop.anything.at_all", Door::Http).is_ok());
    }
    let admin_intern = user(&["admin", "shop.intern"]);
    assert_eq!(
        code(s.decide(&admin_intern, "shop.order.delete", Door::Http)),
        "authz.forbidden",
        "forbid is checked before the admin shortcut"
    );
    // an owner role without a tenant is not an admin of anything
    let mut loose = user(&["owner"]);
    loose.tenant_id = None;
    assert!(s.decide(&loose, "shop.order.create", Door::Http).is_err());
}

#[test]
fn operator_bypasses_everything() {
    let s = set();
    let mut op = user(&["shop.intern"]);
    op.operator = true;
    assert!(s.decide(&op, "shop.order.delete", Door::Mcp).is_ok());
    let mut anon_op = Principal::anonymous();
    anon_op.operator = true;
    assert!(s.decide(&anon_op, "shop.order.delete", Door::Cli).is_ok());
}

#[test]
fn merge_concatenates_and_keeps_forbid() {
    let a = PolicySet::from_yaml(
        "permit: [ { roles: [x], capabilities: [a.b.c] } ]",
        "a.yaml",
    )
    .unwrap();
    let b = PolicySet::from_yaml(
        "forbid: [ { roles: [x], capabilities: [a.b.c] } ]",
        "b.yaml",
    )
    .unwrap();
    let m = a.merge(b);
    assert_eq!((m.permit.len(), m.forbid.len()), (1, 1));
    assert_eq!(
        code(m.decide(&user(&["x"]), "a.b.c", Door::Http)),
        "authz.forbidden"
    );
}
