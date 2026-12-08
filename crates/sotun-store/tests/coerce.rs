//! Input validation: what a create or update call may write, and how values are normalised.
mod common;

use serde_json::{Map, Value, json};
use sotun_model::ModelDef;
use sotun_store::coerce::{self, prepare};
use sotun_store::sql::Bind;

fn model(name: &str) -> ModelDef {
    common::shop().models.get(name).unwrap().clone()
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn codes(e: &sotun_types::Error) -> Vec<String> {
    e.errors.iter().map(|x| x.code.clone()).collect()
}

fn paths(e: &sotun_types::Error) -> Vec<String> {
    e.errors.iter().map(|x| x.path.clone()).collect()
}

fn create(m: &str, v: Value) -> Result<coerce::Prepared, sotun_types::Error> {
    prepare(&model(m), &obj(v), true, None, &[])
}

fn text_of(p: &coerce::Prepared, col: &str) -> Option<String> {
    p.cols
        .iter()
        .find(|(c, _)| c == col)
        .and_then(|(_, t)| match &t.bind {
            Bind::Text(s) => Some(s.clone()),
            _ => None,
        })
}

#[test]
fn a_valid_create_produces_typed_parameters() {
    let p = create(
        "customer",
        json!({ "name": "Ada", "email": "ada@example.com", "credit_limit": "250.50" }),
    )
    .unwrap();
    assert_eq!(text_of(&p, "name").as_deref(), Some("Ada"));
    assert_eq!(text_of(&p, "credit_limit").as_deref(), Some("250.50"));
    assert!(p.names.contains(&"email".to_string()));
}

#[test]
fn all_problems_are_reported_together_with_paths() {
    let e = create("customer", json!({ "email": "not-an-email", "nope": 1 })).unwrap_err();
    assert_eq!(e.status, 422);
    let ps = paths(&e);
    assert!(
        ps.iter().any(|p| p == "/fields/name"),
        "required name missing: {ps:?}"
    );
    assert!(ps.iter().any(|p| p == "/fields/email"), "bad email: {ps:?}");
    assert!(
        ps.iter().any(|p| p.ends_with("nope")),
        "unknown field: {ps:?}"
    );
    assert!(e.errors.len() >= 3, "{:?}", e.errors);
}

#[test]
fn required_fields_cannot_be_null_or_missing_on_create() {
    let e = create("customer", json!({ "name": null })).unwrap_err();
    assert!(
        codes(&e).contains(&"validation.required".to_string()),
        "{:?}",
        codes(&e)
    );
    let e = create("order", json!({ "number": "A-1" })).unwrap_err();
    assert!(
        paths(&e).iter().any(|p| p == "/fields/customer"),
        "{:?}",
        paths(&e)
    );
}

#[test]
fn money_must_be_an_exact_decimal_string_within_scale() {
    for good in ["0", "19.99", "5.00", "1000000.5"] {
        assert!(
            create("customer", json!({ "name": "A", "credit_limit": good })).is_ok(),
            "{good} should be accepted"
        );
    }
    for bad in [
        "abc", "1e3", "1,5", "12.345", "", "0x10", "NaN", "Infinity", "1.2.3",
    ] {
        assert!(
            create("customer", json!({ "name": "A", "credit_limit": bad })).is_err(),
            "{bad:?} must be rejected"
        );
    }
    // credit_limit has `min: 0`
    assert!(create("customer", json!({ "name": "A", "credit_limit": "-0.01" })).is_err());
    assert!(create("customer", json!({ "name": "A", "credit_limit": true })).is_err());
    assert!(create("customer", json!({ "name": "A", "credit_limit": ["1"] })).is_err());
}

#[test]
fn a_json_float_is_never_taken_as_money() {
    // 0.1 + 0.2 style values must not sneak in through a binary float
    let r = create(
        "customer",
        json!({ "name": "A", "credit_limit": 0.30000000000000004 }),
    );
    match r {
        Err(_) => {}
        Ok(p) => {
            let s = text_of(&p, "credit_limit").expect("a text parameter, never a float");
            assert!(
                !s.contains("000000004"),
                "float artefact leaked into money: {s}"
            );
        }
    }
}

#[test]
fn text_rules_nul_and_length() {
    assert!(create("customer", json!({ "name": "a\u{0}b" })).is_err());
    let long = "x".repeat(coerce::MAX_STRING + 1);
    assert!(create("customer", json!({ "name": long })).is_err());
    assert!(create("customer", json!({ "name": 5 })).is_err());
}

#[test]
fn engine_owned_fields_cannot_be_written_by_callers() {
    // `status` is readonly (only the workflow moves it) and `total` is a stored computed field
    let e = create(
        "order",
        json!({ "number": "A", "customer": uuid::Uuid::new_v4().to_string(), "status": "paid" }),
    )
    .unwrap_err();
    assert!(
        paths(&e).iter().any(|p| p == "/fields/status"),
        "{:?}",
        e.errors
    );
    let e = create(
        "order",
        json!({ "number": "A", "customer": uuid::Uuid::new_v4().to_string(), "total": "1.00" }),
    )
    .unwrap_err();
    assert!(
        paths(&e).iter().any(|p| p == "/fields/total"),
        "{:?}",
        e.errors
    );
    // the engine may write them (workflow transition, recompute)
    let ok = prepare(
        &model("order"),
        &obj(json!({ "status": "placed", "total": "1.00" })),
        false,
        None,
        &["status".to_string(), "total".to_string()],
    );
    assert!(ok.is_ok(), "{:?}", ok.err());
}

#[test]
fn virtual_computed_fields_are_never_writable() {
    let e = prepare(
        &model("order"),
        &obj(json!({ "label": "x" })),
        false,
        None,
        &["label".to_string()],
    )
    .unwrap_err();
    assert!(
        paths(&e).iter().any(|p| p == "/fields/label"),
        "{:?}",
        e.errors
    );
}

#[test]
fn the_write_mask_hides_fields_the_caller_may_not_touch() {
    let allowed = vec!["name".to_string(), "email".to_string()];
    let ok = prepare(
        &model("customer"),
        &obj(json!({ "name": "A" })),
        true,
        Some(&allowed),
        &[],
    );
    assert!(ok.is_ok(), "{:?}", ok.err());
    let e = prepare(
        &model("customer"),
        &obj(json!({ "name": "A", "secret_note": "hi" })),
        true,
        Some(&allowed),
        &[],
    )
    .unwrap_err();
    assert_eq!(e.status, 403, "{e:?}");
}

#[test]
fn system_columns_cannot_be_written() {
    for k in [
        "id",
        "tenant_id",
        "version",
        "created_at",
        "updated_at",
        "deleted_at",
    ] {
        let r = prepare(
            &model("tag"),
            &obj(json!({ "name": "t", k: "x" })),
            true,
            None,
            &[],
        );
        assert!(r.is_err(), "{k} must not be writable");
    }
}

#[test]
fn format_checks() {
    assert!(coerce::is_email("a@b.co"));
    assert!(!coerce::is_email("a@b"));
    assert!(!coerce::is_email("a b@c.com"));
    assert!(!coerce::is_email("@c.com"));
    assert!(coerce::is_url("https://example.com/x"));
    assert!(!coerce::is_url("javascript:alert(1)"));
    assert!(coerce::is_phone("+44 7771 200075"));
    assert!(!coerce::is_phone("call me"));
}

#[test]
fn decimal_text_compares_exactly() {
    use std::cmp::Ordering::*;
    assert_eq!(coerce::dec_cmp_int("10.00", 10), Equal);
    assert_eq!(coerce::dec_cmp_int("10.01", 10), Greater);
    assert_eq!(coerce::dec_cmp_int("9.99", 10), Less);
    assert_eq!(coerce::dec_cmp_int("-0.5", 0), Less);
    assert_eq!(coerce::dec_cmp_int("99999999999999999999.99", 10), Greater);
}

#[test]
fn json_numbers_for_money_are_taken_only_when_they_lose_nothing() {
    // an integer and a short fraction are exact
    assert!(create("customer", json!({ "name": "A", "credit_limit": 12 })).is_ok());
    let p = create("customer", json!({ "name": "A", "credit_limit": 19.99 })).unwrap();
    assert_eq!(text_of(&p, "credit_limit").as_deref(), Some("19.99"));
    // anything that went through a binary float with more digits than f64 holds exactly is refused
    assert!(
        create(
            "customer",
            json!({ "name": "A", "credit_limit": 0.30000000000000004 })
        )
        .is_err()
    );
    assert!(create("customer", json!({ "name": "A", "credit_limit": 12.345 })).is_err());
    assert!(create("customer", json!({ "name": "A", "credit_limit": 1.0e25 })).is_err());
}
