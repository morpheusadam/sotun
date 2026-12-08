//! The filter-to-SQL compiler: values are always bind parameters (or escaped literals in DDL
//! mode), identifiers come from the validated model, and hostile input is rejected up front.
mod common;

use serde_json::{Value, json};
use sotun_model::{Filter, ModelDef};
use sotun_store::names::{q, qt, schema_name, tenant_of_schema};
use sotun_store::sql::{Bind, Compiler, Typed};
use uuid::Uuid;

fn order() -> ModelDef {
    common::shop().models.get("order").unwrap().clone()
}

fn flt(v: Value) -> Filter {
    Filter::from_value(&v).unwrap_or_else(|e| panic!("{v} must parse: {e}"))
}

/// Compile with bind parameters. Returns the SQL and the collected binds.
fn compile(v: Value) -> Result<(String, Vec<Typed>), sotun_types::Error> {
    compile_with(v, false, None)
}

fn compile_with(
    v: Value,
    literal: bool,
    allowed: Option<&[String]>,
) -> Result<(String, Vec<Typed>), sotun_types::Error> {
    let model = order();
    let mut binds = vec![];
    let sql = Compiler {
        model: &model,
        literal,
        alias: "r",
        allowed,
        binds: &mut binds,
    }
    .compile(&flt(v))?;
    Ok((sql, binds))
}

fn code(v: Value) -> String {
    compile(v).expect_err("must be rejected").code
}

#[test]
fn values_travel_as_bind_parameters_never_in_the_sql_text() {
    let evil = "x'; drop table users; --";
    let (sql, binds) = compile(json!({ "number": evil })).unwrap();
    assert!(!sql.contains("drop"), "{sql}");
    assert!(!sql.contains(evil), "{sql}");
    assert!(sql.contains("$1::"), "{sql}");
    assert_eq!(binds.len(), 1);
    assert!(matches!(&binds[0].bind, Bind::Text(s) if s == evil));
}

#[test]
fn identifiers_are_quoted_and_use_the_alias() {
    let (sql, _) = compile(json!({ "number": "A-1" })).unwrap();
    assert!(sql.contains("r.\"number\""), "{sql}");
}

#[test]
fn a_field_name_that_looks_like_sql_is_unknown_not_executed() {
    for name in [
        "number\"; drop table x; --",
        "number or 1=1",
        "1=1) --",
        "r.number",
        "",
    ] {
        let err = compile(json!({ name: "a" })).err();
        // `Filter::from_value` may also refuse the shape; either way no SQL comes out.
        if let Some(e) = err {
            assert!(
                e.code == "filter.unknown_field" || e.status == 422,
                "{name:?} -> {}",
                e.code
            );
        } else {
            panic!("{name:?} compiled");
        }
    }
}

#[test]
fn unknown_fields_get_a_hint() {
    let e = compile(json!({ "numbr": "A" })).unwrap_err();
    assert_eq!(e.code, "filter.unknown_field");
    assert!(
        e.detail.as_deref().unwrap_or("").contains("number"),
        "{e:?}"
    );
}

#[test]
fn system_columns_can_be_filtered() {
    let (sql, _) = compile(json!({ "created_at": { "gte": "2026-01-01T00:00:00Z" } })).unwrap();
    assert!(sql.contains("\"created_at\""), "{sql}");
    let (sql, _) = compile(json!({ "id": Uuid::nil().to_string() })).unwrap();
    assert!(sql.contains("\"id\""), "{sql}");
}

#[test]
fn fields_the_caller_may_not_read_cannot_be_filtered_on() {
    let allowed = vec!["number".to_string()];
    assert!(compile_with(json!({ "number": "A" }), false, Some(&allowed)).is_ok());
    let e = compile_with(json!({ "note": "secret" }), false, Some(&allowed)).unwrap_err();
    assert_eq!(e.code, "forbidden.field");
    assert_eq!(e.status, 403);
}

#[test]
fn deep_nesting_is_refused() {
    let mut v = json!({ "number": "A" });
    for _ in 0..40 {
        v = json!({ "not": v });
    }
    assert_eq!(code(v), "filter.too_deep");
    // a reasonable depth still works
    let mut ok = json!({ "number": "A" });
    for _ in 0..10 {
        ok = json!({ "not": ok });
    }
    assert!(compile(ok).is_ok());
}

#[test]
fn in_lists_are_capped_at_500() {
    let many: Vec<Value> = (0..501).map(|i| json!(format!("N{i}"))).collect();
    assert_eq!(
        code(json!({ "number": { "in": many } })),
        "filter.bad_value"
    );
    let fine: Vec<Value> = (0..500).map(|i| json!(format!("N{i}"))).collect();
    let (sql, binds) = compile(json!({ "number": { "in": fine } })).unwrap();
    assert_eq!(binds.len(), 500);
    assert!(sql.contains("in ("), "{sql}");
}

#[test]
fn in_with_null_and_empty_lists_follow_sql_semantics() {
    let (sql, _) = compile(json!({ "number": { "in": [] } })).unwrap();
    assert_eq!(sql, "false");
    let (sql, _) = compile(json!({ "number": { "nin": [] } })).unwrap();
    assert_eq!(sql, "true");
    let (sql, _) = compile(json!({ "number": { "in": [null] } })).unwrap();
    assert!(sql.ends_with("is null"), "{sql}");
    let (sql, binds) = compile(json!({ "number": { "in": ["A", null] } })).unwrap();
    assert!(sql.contains("or") && sql.contains("is null"), "{sql}");
    assert_eq!(binds.len(), 1);
    let e = compile(json!({ "number": { "in": "A" } })).unwrap_err();
    assert_eq!(e.code, "filter.bad_value");
}

#[test]
fn null_comparisons_use_is_null() {
    let (sql, binds) = compile(json!({ "note": null })).unwrap();
    assert!(sql.ends_with("is null"), "{sql}");
    assert!(binds.is_empty());
    let (sql, _) = compile(json!({ "note": { "ne": null } })).unwrap();
    assert!(sql.ends_with("is not null"), "{sql}");
    let (sql, _) = compile(json!({ "note": { "is_null": false } })).unwrap();
    assert!(sql.ends_with("is not null"), "{sql}");
}

#[test]
fn not_equal_keeps_null_rows() {
    let (sql, _) = compile(json!({ "number": { "ne": "A" } })).unwrap();
    assert!(sql.contains("is distinct from"), "{sql}");
}

#[test]
fn empty_and_or_are_true_and_false() {
    assert_eq!(compile(json!({ "and": [] })).unwrap().0, "true");
    assert_eq!(compile(json!({ "or": [] })).unwrap().0, "false");
}

#[test]
fn like_needs_a_text_field_and_a_text_pattern() {
    let (sql, binds) = compile(json!({ "number": { "ilike": "%a%" } })).unwrap();
    assert!(sql.contains("ilike"), "{sql}");
    assert_eq!(binds.len(), 1);
    assert_eq!(
        code(json!({ "subtotal": { "like": "1%" } })),
        "filter.bad_value"
    );
    assert_eq!(code(json!({ "number": { "like": 5 } })), "filter.bad_value");
}

#[test]
fn ordering_is_not_defined_for_booleans() {
    // `vip` lives on customer; order has no bool, so use the customer model here
    let model = common::shop().models.get("customer").unwrap().clone();
    let mut binds = vec![];
    let e = Compiler {
        model: &model,
        literal: false,
        alias: "",
        allowed: None,
        binds: &mut binds,
    }
    .compile(&flt(json!({ "vip": { "gt": true } })))
    .unwrap_err();
    assert_eq!(e.code, "filter.bad_value");
}

#[test]
fn values_are_checked_against_the_field_type() {
    assert_eq!(
        code(json!({ "subtotal": { "gt": "abc" } })),
        "filter.bad_value"
    );
    assert_eq!(
        code(json!({ "placed_on": "not-a-date" })),
        "filter.bad_value"
    );
    // an unknown enum value is not an error: it is a bound text parameter that matches no row
    assert!(compile(json!({ "status": "banana" })).is_ok());
    assert_eq!(
        code(json!({ "customer": "not-a-uuid" })),
        "filter.bad_value"
    );
    assert!(compile(json!({ "subtotal": { "gt": "10.50" } })).is_ok());
    assert!(compile(json!({ "status": "paid" })).is_ok());
}

#[test]
fn money_filters_keep_the_exact_decimal_text() {
    let (_, binds) = compile(json!({ "subtotal": { "gte": "19.99" } })).unwrap();
    assert!(
        matches!(&binds[0].bind, Bind::Text(s) if s == "19.99"),
        "{:?}",
        binds[0]
    );
    assert!(binds[0].cast.starts_with("numeric"), "{}", binds[0].cast);
}

#[test]
fn literal_mode_escapes_quotes() {
    let (sql, binds) = compile_with(json!({ "number": "O'Brien'; --" }), true, None).unwrap();
    assert!(binds.is_empty());
    assert!(sql.contains("'O''Brien''; --'"), "{sql}");
    assert_eq!(Typed::text("a'b", "text").literal(), "'a''b'::text");
    assert_eq!(Typed::int(7).literal(), "(7)::bigint");
    assert_eq!(Typed::boolean(true).literal(), "true");
    assert_eq!(Typed::null("uuid").literal(), "null::uuid");
    assert_eq!(
        Typed::json(json!({"a": "it's"})).literal(),
        "'{\"a\":\"it''s\"}'::jsonb"
    );
}

#[test]
fn placeholders_are_numbered_in_order() {
    let (sql, binds) = compile(json!({ "and": [
        { "number": "A" }, { "status": "paid" }, { "number": { "ne": "B" } }
    ]}))
    .unwrap();
    assert_eq!(binds.len(), 3);
    for i in 1..=3 {
        assert!(sql.contains(&format!("${i}::")), "{sql}");
    }
}

#[test]
fn identifier_quoting_doubles_embedded_quotes() {
    assert_eq!(q("order"), "\"order\"");
    assert_eq!(q("a\"b"), "\"a\"\"b\"");
    assert_eq!(q("x\"; drop table y; --"), "\"x\"\"; drop table y; --\"");
    assert_eq!(qt("t_1", "shop_order"), "\"t_1\".\"shop_order\"");
}

#[test]
fn schema_names_round_trip_and_reject_lookalikes() {
    let id = Uuid::new_v4();
    let s = schema_name(id);
    assert!(s.starts_with("t_") && s.len() == 34, "{s}");
    assert_eq!(tenant_of_schema(&s), Some(id));
    assert_eq!(tenant_of_schema("public"), None);
    assert_eq!(tenant_of_schema("t_123"), None);
    assert_eq!(tenant_of_schema(&format!("x_{}", id.simple())), None);
    assert_eq!(tenant_of_schema(&format!("t_{}", "z".repeat(32))), None);
}
