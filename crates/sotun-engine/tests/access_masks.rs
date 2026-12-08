//! Read masks computed by `access_for`: relation fields (SEC-10), inherited parent fields
//! (SEC-9a) and malformed `fields` shapes (SEC-4, fail closed).

use serde_json::{Value, json};
use sotun_authz::{PolicySet, Rule};
use sotun_engine::access_for;
use sotun_kernel::{Ctx, Kernel};
use sotun_mcp::AppCatalog;
use sotun_model::{AppDef, ModelDef};
use sotun_types::{Door, Principal};
use uuid::Uuid;

fn app() -> AppDef {
    serde_json::from_value(json!({
        "app": "shop",
        "version": "1.0.0",
        "title": "Shop",
        "models": {
            "tag": {
                "title": "Tag",
                "fields": { "label": { "type": "string" } }
            },
            "order": {
                "title": "Order",
                "fields": {
                    "title": { "type": "string" },
                    "status": { "type": "enum", "values": ["open", "done"] },
                    "lines": { "type": "one2many", "to": "order_line", "inverse": "order" },
                    "tags": { "type": "many2many", "to": "tag" },
                    "ghosts": { "type": "many2many", "to": "nowhere" },
                    "shout": { "type": "string", "compute": "coalesce(title, 'none')" }
                }
            },
            "order_line": {
                "title": "Order line",
                "parent": { "field": "order", "inherit": { "status": "status" } },
                "fields": {
                    "order": { "type": "ref", "to": "order", "required": true },
                    "status": { "type": "enum", "values": ["open", "done"] },
                    "qty": { "type": "int" }
                }
            }
        }
    }))
    .expect("test app parses")
}

fn model(app: &AppDef, key: &str) -> ModelDef {
    app.models.get(key).expect("model exists").clone()
}

fn clerk() -> Principal {
    Principal {
        user_id: Some(Uuid::now_v7()),
        tenant_id: Some(Uuid::now_v7()),
        roles: vec!["shop.clerk".into()],
        ..Default::default()
    }
}

fn admin() -> Principal {
    Principal {
        user_id: Some(Uuid::now_v7()),
        tenant_id: Some(Uuid::now_v7()),
        roles: vec!["admin".into()],
        ..Default::default()
    }
}

fn ctx(policy: &str, p: Principal, with_catalog: bool) -> Ctx {
    let policy = PolicySet::from_yaml(policy, "policies.yaml").expect("policy loads");
    let mut b = Kernel::builder().resource(policy);
    if with_catalog {
        b = b.resource(AppCatalog(vec![app()]));
    }
    let kernel = b.build().expect("kernel builds");
    Ctx::new(&kernel, p, Door::Http)
}

fn read_of(ctx: &Ctx, cap: &str, key: &str) -> Option<Vec<String>> {
    let a = app();
    access_for(ctx, cap, &model(&a, key)).expect("access").read
}

fn has(read: &Option<Vec<String>>, f: &str) -> bool {
    read.as_ref().is_none_or(|l| l.iter().any(|x| x == f))
}

const BASE: &str = r#"
permit:
  - roles: [shop.clerk]
    capabilities: [shop.order.get, shop.order.list, shop.order_line.get, shop.order_line.list, shop.tag.list]
"#;

// ------------------------------------------------------------------ SEC-10: relations

#[test]
fn relation_fields_follow_the_target_list_permission() {
    let c = ctx(BASE, clerk(), true);
    let r = read_of(&c, "shop.order.get", "order");
    assert!(has(&r, "title"));
    assert!(
        has(&r, "lines"),
        "order_line.list is permitted without a row scope"
    );
    assert!(has(&r, "tags"), "tag.list is permitted without a row scope");
}

#[test]
fn relation_field_hidden_without_target_permission() {
    let c = ctx(
        r#"
permit:
  - roles: [shop.clerk]
    capabilities: [shop.order.get, shop.order_line.list]
"#,
        clerk(),
        true,
    );
    let r = read_of(&c, "shop.order.get", "order");
    assert!(has(&r, "title"));
    assert!(has(&r, "lines"));
    assert!(!has(&r, "tags"), "no permit on shop.tag.list: {r:?}");
}

#[test]
fn relation_field_hidden_when_target_is_row_scoped() {
    let c = ctx(
        r#"
permit:
  - roles: [shop.clerk]
    capabilities: [shop.order.get, shop.order_line.list]
  - roles: [shop.clerk]
    capabilities: [shop.tag.list]
    when: { owner: true }
"#,
        clerk(),
        true,
    );
    let r = read_of(&c, "shop.order.get", "order");
    assert!(
        !has(&r, "tags"),
        "a scoped target would leak every row: {r:?}"
    );
    assert!(has(&r, "lines"));
}

#[test]
fn relation_field_hidden_when_target_is_forbidden() {
    let c = ctx(
        r#"
permit:
  - roles: [shop.clerk]
    capabilities: ["shop.*.*"]
forbid:
  - roles: [shop.clerk]
    capabilities: [shop.tag.list]
"#,
        clerk(),
        true,
    );
    let r = read_of(&c, "shop.order.get", "order");
    assert!(!has(&r, "tags"), "{r:?}");
    assert!(has(&r, "lines"));
}

#[test]
fn unresolvable_relation_target_is_hidden() {
    let c = ctx(BASE, clerk(), true);
    let r = read_of(&c, "shop.order.get", "order");
    assert!(
        !has(&r, "ghosts"),
        "target model `nowhere` does not exist: {r:?}"
    );
}

#[test]
fn relation_fields_hidden_without_a_catalog() {
    let c = ctx(BASE, clerk(), false);
    let r = read_of(&c, "shop.order.get", "order");
    assert!(has(&r, "title"));
    assert!(!has(&r, "lines"), "{r:?}");
    assert!(!has(&r, "tags"), "{r:?}");
}

#[test]
fn admins_keep_every_relation_field() {
    let c = ctx(BASE, admin(), true);
    assert_eq!(read_of(&c, "shop.order.get", "order"), None);
}

#[test]
fn relation_hiding_keeps_an_existing_field_mask() {
    let c = ctx(
        r#"
permit:
  - roles: [shop.clerk]
    capabilities: [shop.order.get, shop.order_line.list]
    fields: [title, lines, tags]
"#,
        clerk(),
        true,
    );
    let r = read_of(&c, "shop.order.get", "order").expect("masked");
    assert_eq!(r, vec!["title".to_string(), "lines".to_string()]);
}

// ------------------------------------------------------------------ SEC-9a: inherited fields

#[test]
fn inherited_field_kept_when_parent_is_readable() {
    let c = ctx(BASE, clerk(), true);
    let r = read_of(&c, "shop.order_line.get", "order_line");
    assert!(has(&r, "status"));
    assert!(has(&r, "qty"));
}

#[test]
fn inherited_field_hidden_when_parent_get_is_denied() {
    let c = ctx(
        r#"
permit:
  - roles: [shop.clerk]
    capabilities: [shop.order_line.get, shop.order_line.list, shop.order.list]
"#,
        clerk(),
        true,
    );
    let r = read_of(&c, "shop.order_line.get", "order_line");
    assert!(!has(&r, "status"), "shop.order.get is not permitted: {r:?}");
    assert!(has(&r, "qty"));
    assert!(has(&r, "order"), "the parent link itself stays");
}

#[test]
fn inherited_field_hidden_when_parent_field_is_masked() {
    let c = ctx(
        r#"
permit:
  - roles: [shop.clerk]
    capabilities: [shop.order_line.get, shop.order_line.list]
  - roles: [shop.clerk]
    capabilities: [shop.order.get]
    fields: { deny: [status] }
"#,
        clerk(),
        true,
    );
    let r = read_of(&c, "shop.order_line.get", "order_line");
    assert!(!has(&r, "status"), "{r:?}");
    assert!(has(&r, "qty"));
}

#[test]
fn inherited_field_hidden_when_parent_cannot_be_resolved() {
    let c = ctx(BASE, clerk(), false);
    let r = read_of(&c, "shop.order_line.get", "order_line");
    assert!(!has(&r, "status"), "{r:?}");
    assert!(has(&r, "qty"));
}

#[test]
fn admins_keep_inherited_fields() {
    let c = ctx(BASE, admin(), true);
    assert_eq!(read_of(&c, "shop.order_line.get", "order_line"), None);
}

// ------------------------------------------------------------------ SEC-4: fail closed

fn mask_policy(fields: Value) -> PolicySet {
    PolicySet {
        permit: vec![Rule {
            roles: vec!["shop.clerk".into()],
            capabilities: vec!["shop.tag.*".into()],
            fields: Some(fields),
            ..Default::default()
        }],
        forbid: vec![],
    }
}

fn tag_access(fields: Value) -> sotun_store::Access {
    let kernel = Kernel::builder()
        .resource(mask_policy(fields))
        .resource(AppCatalog(vec![app()]))
        .build()
        .expect("kernel builds");
    let c = Ctx::new(&kernel, clerk(), Door::Http);
    access_for(&c, "shop.tag.list", &model(&app(), "tag")).expect("access")
}

#[test]
fn malformed_masks_deny_everything() {
    for bad in [
        json!({ "raed": ["label"] }),
        json!("label"),
        json!(5),
        json!(true),
        json!({}),
        json!({ "read": "label" }),
        json!({ "allow": "label" }),
        json!({ "deny": { "label": 1 } }),
        json!({ "allow": ["label"], "typo": 1 }),
    ] {
        let a = tag_access(bad.clone());
        assert_eq!(a.read, Some(vec![]), "read for {bad}");
        assert_eq!(a.write, Some(vec![]), "write for {bad}");
    }
}

#[test]
fn well_formed_masks_still_work() {
    let a = tag_access(json!(["label"]));
    assert_eq!(a.read, Some(vec!["label".to_string()]));
    assert_eq!(a.write, Some(vec!["label".to_string()]));
    let a = tag_access(json!({ "deny": ["label"] }));
    assert_eq!(a.read, Some(vec![]));
    let a = tag_access(Value::Null);
    assert_eq!(a.read, None);
    let a = tag_access(json!({ "read": ["label"], "write": [] }));
    assert_eq!(a.read, Some(vec!["label".to_string()]));
    assert_eq!(a.write, Some(vec![]));
}

#[test]
fn virtual_computed_fields_stay_readable_when_a_relation_is_hidden() {
    // `ghosts` cannot be resolved, so the read mask is built; `shout` (computed on read, no
    // column) must still be in it for a caller with no field mask of their own.
    let c = ctx(BASE, clerk(), true);
    let r = read_of(&c, "shop.order.get", "order");
    assert!(!has(&r, "ghosts"), "{r:?}");
    assert!(has(&r, "shout"), "a computed field vanished: {r:?}");
}

#[test]
fn inherited_fields_are_hidden_when_the_parent_is_row_scoped() {
    let c = ctx(
        r#"
permit:
  - roles: [shop.clerk]
    capabilities: [shop.order.get]
    when: { owner: true }
  - roles: [shop.clerk]
    capabilities: [shop.order_line.get, shop.order_line.list]
"#,
        clerk(),
        true,
    );
    let r = read_of(&c, "shop.order_line.get", "order_line");
    assert!(has(&r, "qty"));
    assert!(
        !has(&r, "status"),
        "the child row cannot say whether its parent is in the caller's scope: {r:?}"
    );
}
