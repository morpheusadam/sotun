//! The filter language: every JSON form parses to one AST, matches records in memory (this is
//! what workflow guards and row scopes use), substitutes `$user`, and is validated against a model.
mod common;

use serde_json::{Map, Value, json};
use sotun_model::{Filter, ModelDef, Op};

fn order() -> ModelDef {
    common::shop().models.get("order").unwrap().clone()
}

fn f(v: Value) -> Filter {
    Filter::from_value(&v).unwrap_or_else(|e| panic!("{v} must parse: {e}"))
}

fn rec(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn problems(flt: &Filter) -> Vec<String> {
    let mut errs = vec![];
    flt.validate(&order(), "/f", &mut errs);
    errs.into_iter().map(|e| e.code).collect()
}

#[test]
fn every_form_parses_to_the_same_ast() {
    let canonical = f(json!({ "field": "subtotal", "op": "gt", "value": "10" }));
    let short = f(json!({ "subtotal": { "gt": "10" } }));
    assert_eq!(canonical.to_value(), short.to_value());
    let anded = f(json!([{ "status": "draft" }, { "subtotal": { "gt": "10" } }]));
    let anded2 = f(json!({ "and": [{ "status": "draft" }, { "subtotal": { "gt": "10" } }] }));
    assert_eq!(anded.to_value(), anded2.to_value());
    // an array value means `in`, null means `is null`
    assert_eq!(
        f(json!({ "status": ["draft", "paid"] })).to_value(),
        f(json!({ "status": { "in": ["draft", "paid"] } })).to_value()
    );
    assert_eq!(
        f(json!({ "note": null })).to_value(),
        f(json!({ "note": { "is_null": true } })).to_value()
    );
}

#[test]
fn nonsense_does_not_parse() {
    for v in [
        json!(5),
        json!("x"),
        json!({ "field": "a", "op": "like2", "value": 1 }),
        json!({ "a": { "bogus": 1 } }),
    ] {
        assert!(Filter::from_value(&v).is_err(), "{v} must not parse");
    }
}

#[test]
fn operators_round_trip_by_name() {
    for op in [
        Op::Eq,
        Op::Ne,
        Op::Lt,
        Op::Lte,
        Op::Gt,
        Op::Gte,
        Op::In,
        Op::Nin,
        Op::Like,
        Op::Ilike,
        Op::IsNull,
    ] {
        assert_eq!(Op::parse(op.as_str()), Some(op));
    }
    assert_eq!(Op::parse("drop table"), None);
}

#[test]
fn matching_compares_numbers_as_decimals_and_dates_as_dates() {
    let m = order();
    let r = rec(
        json!({ "subtotal": "100.10", "placed_on": "2026-12-01", "status": "draft", "number": "SO-1", "note": null }),
    );
    let ok = |v: Value| f(v).matches(&m, &r);
    assert!(ok(json!({ "subtotal": { "gt": "100.09" } })));
    assert!(
        ok(json!({ "subtotal": { "lte": "100.1" } })),
        "100.10 equals 100.1"
    );
    assert!(!ok(json!({ "subtotal": { "gt": "100.10" } })));
    assert!(ok(
        json!({ "placed_on": { "gte": "2026-12-01", "lt": "2026-12-02" } })
    ));
    assert!(ok(json!({ "status": ["draft", "paid"] })));
    assert!(ok(json!({ "status": { "nin": ["paid", "cancelled"] } })));
    assert!(ok(json!({ "number": { "like": "SO-%" } })));
    assert!(ok(json!({ "number": { "ilike": "so-_" } })));
    assert!(
        !ok(json!({ "number": { "like": "so-_" } })),
        "like is case sensitive"
    );
    assert!(ok(json!({ "note": null })));
    assert!(ok(
        json!({ "or": [{ "status": "paid" }, { "number": "SO-1" }] })
    ));
    assert!(ok(json!({ "not": { "status": "paid" } })));
}

#[test]
fn comparisons_with_a_missing_value_are_false_like_sql() {
    let m = order();
    let r = rec(json!({ "number": "SO-1" }));
    let ok = |v: Value| f(v).matches(&m, &r);
    assert!(!ok(json!({ "subtotal": { "gt": "0" } })));
    assert!(!ok(json!({ "subtotal": { "lte": "0" } })));
    assert!(
        !ok(json!({ "subtotal": { "ne": "5" } })),
        "ne against null is false, as in SQL"
    );
    assert!(ok(json!({ "subtotal": null })));
}

#[test]
fn like_wildcards_are_not_regexes() {
    let m = order();
    let r = rec(json!({ "number": "a.b(c)" }));
    assert!(f(json!({ "number": { "like": "a.b(c)" } })).matches(&m, &r));
    assert!(!f(json!({ "number": { "like": "a.b(.)" } })).matches(&m, &r));
    assert!(f(json!({ "number": { "like": "%(c)" } })).matches(&m, &r));
}

#[test]
fn user_variable_is_substituted_everywhere() {
    let flt = f(json!({ "or": [{ "created_by": "$user" }, { "created_by": ["$user", "other"] }] }));
    let out = flt
        .substitute(&|name| (name == "user").then(|| json!("u-7")))
        .to_value()
        .to_string();
    assert!(!out.contains("$user"), "{out}");
    assert!(out.contains("u-7"));
    // unknown variables stay untouched
    let keep = f(json!({ "created_by": "$nobody" }))
        .substitute(&|_| None)
        .to_value()
        .to_string();
    assert!(keep.contains("$nobody"));
}

#[test]
fn validate_checks_fields_operators_and_values() {
    assert!(problems(&f(json!({ "subtotal": { "gte": "0" } }))).is_empty());
    assert!(
        problems(&f(
            json!({ "created_at": { "gt": "2026-01-01T00:00:00Z" } })
        ))
        .is_empty(),
        "system columns are filterable"
    );
    assert!(problems(&f(json!({ "nope": 1 }))).contains(&"filter.unknown_field".to_string()));
    assert!(
        !problems(&f(json!({ "subtotal": { "like": "1%" } }))).is_empty(),
        "like is for text only"
    );
    // `and` with a non-array is read as a field called `and`, which no model has
    assert!(problems(&f(json!({ "and": 5 }))).contains(&"filter.unknown_field".to_string()));
    // value shapes are checked when the filter is compiled to SQL (see the store tests)
    assert!(
        !problems(&f(json!({ "label": "x" }))).is_empty(),
        "virtual computed fields cannot be filtered"
    );
}

#[test]
fn fields_lists_every_field_used() {
    let flt = f(
        json!({ "or": [{ "status": "x" }, { "and": [{ "subtotal": { "gt": 1 } }, { "not": { "note": null } }] }] }),
    );
    let mut fs = flt.fields();
    fs.sort();
    assert_eq!(fs, ["note", "status", "subtotal"]);
}
