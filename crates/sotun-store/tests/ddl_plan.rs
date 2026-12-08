//! The DDL planner is pure: desired tables in, steps out. Fresh plans create everything, a plan
//! against a matching live state is empty, and only drops are destructive.
mod common;

use std::collections::HashMap;

use sotun_store::ddl::{self, Live, LiveCol, LiveTable};
use sotun_store::names::schema_name;
use sotun_store::{Catalog, StepKind, plan_fresh};
use uuid::Uuid;

fn specs_of(c: &Catalog) -> Vec<ddl::TableSpec> {
    ddl::specs(c, &schema_name(Uuid::nil())).unwrap()
}

/// The live state a database would report after the specs were applied.
fn live_from(specs: &[ddl::TableSpec]) -> Live {
    let mut live = Live::default();
    for t in specs {
        let mut lt = LiveTable {
            rls: true,
            forced: true,
            policy: true,
            granted: true,
            ..Default::default()
        };
        for c in &t.cols {
            lt.cols.insert(
                c.name.clone(),
                LiveCol {
                    ty: c.ty.clone(),
                    not_null: c.not_null,
                    default: c.default.clone(),
                },
            );
        }
        lt.constraints = t.constraints.iter().map(|o| o.name.clone()).collect();
        lt.indexes = t.indexes.iter().map(|o| o.name.clone()).collect();
        live.tables.insert(t.name.clone(), lt);
    }
    live
}

fn plan_against(
    live: &Live,
    specs: &[ddl::TableSpec],
    manifests: HashMap<String, Vec<String>>,
) -> ddl::Plan {
    ddl::plan(
        &schema_name(Uuid::nil()),
        specs,
        live,
        &manifests,
        &HashMap::new(),
    )
}

#[test]
fn a_fresh_plan_creates_every_table_safely() {
    let p = plan_fresh(&common::catalog()).unwrap();
    assert!(!p.is_empty());
    assert!(!p.has_destructive(), "a fresh database never loses data");
    let sql = p.render();
    for t in ["shop_customer", "shop_order", "shop_tag"] {
        assert!(
            sql.contains("create table") && sql.contains(t),
            "{t} missing:\n{sql}"
        );
    }
    assert!(p.steps.iter().all(|s| s.kind != StepKind::Destructive));
}

#[test]
fn every_table_gets_tenant_isolation() {
    let sql = plan_fresh(&common::catalog()).unwrap().render();
    for t in ["shop_customer", "shop_order", "shop_tag"] {
        let count = |needle: &str| {
            sql.lines()
                .filter(|l| l.contains(needle) && l.contains(&format!("\"{t}\"")))
                .count()
        };
        assert!(count("enable row level security") >= 1, "{t}: no RLS");
        assert!(
            count("force row level security") >= 1,
            "{t}: RLS not forced"
        );
        assert!(
            count("create policy tenant_isolation") >= 1,
            "{t}: no policy"
        );
        assert!(count("to sotun_app") >= 1, "{t}: no grant");
    }
    assert!(sql.contains("tenant_id = sotun.tid()"));
}

#[test]
fn tables_exist_before_the_foreign_keys_that_point_at_them() {
    let p = plan_fresh(&common::catalog()).unwrap();
    let last_create = p
        .steps
        .iter()
        .rposition(|s| s.sql.starts_with("create table"))
        .expect("create table steps");
    let first_fk = p
        .steps
        .iter()
        .position(|s| s.summary.starts_with("foreign key"))
        .expect("the order -> customer foreign key");
    assert!(
        last_create < first_fk,
        "all tables first, then foreign keys"
    );
    let fk = p
        .steps
        .iter()
        .find(|s| s.summary.starts_with("foreign key"))
        .unwrap();
    assert!(
        fk.sql.to_lowercase().contains("restrict"),
        "customer is `restrict`: {}",
        fk.sql
    );
}

#[test]
fn stored_computed_fields_are_columns_virtual_ones_are_not() {
    let specs = specs_of(&common::catalog());
    let order = specs.iter().find(|t| t.name == "shop_order").unwrap();
    let cols: Vec<&str> = order.cols.iter().map(|c| c.name.as_str()).collect();
    for c in [
        "id",
        "tenant_id",
        "total",
        "due_on",
        "subtotal",
        "status",
        "version",
    ] {
        assert!(cols.contains(&c), "{c} missing from {cols:?}");
    }
    assert!(
        !cols.contains(&"label"),
        "virtual fields have no column: {cols:?}"
    );
}

#[test]
fn money_is_numeric_never_floating_point() {
    let specs = specs_of(&common::catalog());
    for t in &specs {
        for c in &t.cols {
            let ty = c.ty.to_lowercase();
            assert!(
                !ty.contains("double") && !ty.contains("real") && !ty.contains("float"),
                "{}.{} is {}",
                t.name,
                c.name,
                c.ty
            );
        }
    }
    let order = specs.iter().find(|t| t.name == "shop_order").unwrap();
    let subtotal = order.cols.iter().find(|c| c.name == "subtotal").unwrap();
    assert!(subtotal.ty.starts_with("numeric"), "{}", subtotal.ty);
}

#[test]
fn a_plan_against_the_matching_live_state_is_empty() {
    let specs = specs_of(&common::catalog());
    let live = live_from(&specs);
    let manifest: HashMap<String, Vec<String>> = HashMap::from([(
        "shop".to_string(),
        specs.iter().map(|t| t.name.clone()).collect(),
    )]);
    let p = plan_against(&live, &specs, manifest);
    assert!(
        p.is_empty(),
        "migrating twice must do nothing:\n{}",
        p.render()
    );
}

#[test]
fn a_new_field_is_a_safe_add_column() {
    let mut app = common::shop();
    let tag = app.models.get_mut("tag").unwrap();
    let mut extra = tag.fields.get("name").unwrap().clone();
    extra.unique = false;
    tag.fields.insert("colour".into(), extra);
    let before = specs_of(&common::catalog());
    let live = live_from(&before);
    let after = ddl::specs(&Catalog::new(vec![app]), &schema_name(Uuid::nil())).unwrap();
    let p = plan_against(&live, &after, HashMap::new());
    assert!(!p.is_empty());
    assert!(!p.has_destructive());
    assert!(p.render().contains("add column"), "{}", p.render());
}

#[test]
fn a_column_nobody_defines_any_more_is_a_destructive_drop() {
    let specs = specs_of(&common::catalog());
    let mut live = live_from(&specs);
    live.tables.get_mut("shop_tag").unwrap().cols.insert(
        "legacy".into(),
        LiveCol {
            ty: "text".into(),
            not_null: false,
            default: None,
        },
    );
    let p = plan_against(&live, &specs, HashMap::new());
    assert!(p.has_destructive(), "{}", p.render());
    let drop = p
        .steps
        .iter()
        .find(|s| s.kind == StepKind::Destructive)
        .unwrap();
    assert!(
        drop.sql.contains("drop column") && drop.sql.contains("legacy"),
        "{}",
        drop.sql
    );
    assert!(p.render().contains("DESTRUCTIVE"));
}

#[test]
fn fingerprints_are_stable_and_follow_the_definition() {
    let a = ddl::fingerprint(&specs_of(&common::catalog()));
    let b = ddl::fingerprint(&specs_of(&common::catalog()));
    assert_eq!(a, b);
    assert_eq!(a.len(), 64, "sha-256 hex: {a}");
    let mut app = common::shop();
    let tag = app.models.get_mut("tag").unwrap();
    let extra = tag.fields.get("name").unwrap().clone();
    tag.fields.insert("colour".into(), extra);
    let c =
        ddl::fingerprint(&ddl::specs(&Catalog::new(vec![app]), &schema_name(Uuid::nil())).unwrap());
    assert_ne!(a, c);
}

#[test]
fn defaults_become_escaped_sql_literals() {
    let app = common::shop();
    let status = app.models["order"].fields.get("status").unwrap();
    assert_eq!(ddl::default_sql(status).as_deref(), Some("'draft'"));
    let mut hostile = status.clone();
    hostile.default = Some(serde_json::json!("it's"));
    assert_eq!(ddl::default_sql(&hostile).as_deref(), Some("'it''s'"));
    hostile.default = Some(serde_json::Value::Null);
    assert_eq!(ddl::default_sql(&hostile), None);
}

#[test]
fn managed_object_names_are_short_and_deterministic() {
    use sotun_store::names::{hash8, join_table, obj_name};
    assert_eq!(hash8("abc"), hash8("abc"));
    assert_ne!(hash8("abc"), hash8("abd"));
    assert_eq!(hash8("abc").len(), 8);
    let long = "x".repeat(200);
    assert!(
        obj_name("idx", &long, &long, "def").len() <= 63,
        "postgres identifiers are 63 bytes"
    );
    assert!(join_table("shop", "order", "tags").len() <= 63);
}
