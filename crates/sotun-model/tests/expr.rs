//! Computed-field expression language: decimal arithmetic (never floats), null propagation,
//! date arithmetic, the closed function set, the length limit and JSON conversion.
mod common;

use std::str::FromStr;

use rust_decimal::Decimal;
use serde_json::{Map, Value, json};
use sotun_model::expr::{EvalCtx, Missing, Ty, Val};
use sotun_model::{Expr, ModelDef};
use time::OffsetDateTime;

fn dec(s: &str) -> Val {
    Val::Num(Decimal::from_str(s).unwrap())
}

fn model() -> ModelDef {
    common::shop().models.get("order").unwrap().clone()
}

fn rec(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn eval_with(src: &str, r: Value) -> Result<Val, Missing> {
    let m = model();
    let r = rec(r);
    let cx = EvalCtx {
        rec: &r,
        model: &m,
        user: Some("u-1"),
        now: OffsetDateTime::from_unix_timestamp(1_796_083_200).unwrap(), // 2026-12-01 00:00 UTC
    };
    Expr::parse(src).unwrap().eval(&cx)
}

fn eval(src: &str) -> Val {
    eval_with(src, json!({})).unwrap()
}

#[test]
fn arithmetic_is_decimal_not_float() {
    // 0.1 + 0.2 is 0.30000000000000004 in binary floating point.
    assert_eq!(eval("0.1 + 0.2"), dec("0.3"));
    assert_eq!(eval("0.1 + 0.2 == 0.3"), Val::Bool(true));
    assert_eq!(eval("19.99 * 3"), dec("59.97"));
    assert_eq!(eval("10 / 4"), dec("2.5"));
    assert_eq!(eval("7 % 3"), dec("1"));
    assert_eq!(eval("-(2 + 3) * 2"), dec("-10"));
}

#[test]
fn rounding_is_half_away_from_zero() {
    assert_eq!(eval("round(1.005, 2)"), dec("1.01"));
    assert_eq!(eval("round(2.5, 0)"), dec("3"));
    assert_eq!(eval("round(-2.5, 0)"), dec("-3"));
    assert_eq!(eval("floor(-1.2)"), dec("-2"));
    assert_eq!(eval("ceil(1.2)"), dec("2"));
    assert_eq!(eval("abs(-3.50)"), dec("3.5"));
}

#[test]
fn money_fields_read_from_strings_and_stay_exact() {
    let v = eval_with(
        "round(subtotal * (1 + tax_rate / 100), 2)",
        json!({ "subtotal": "100.10", "tax_rate": "20.00" }),
    )
    .unwrap();
    assert_eq!(v, dec("120.12"));
}

#[test]
fn null_propagates_through_arithmetic() {
    assert_eq!(
        eval_with("subtotal + 1", json!({ "subtotal": null })).unwrap(),
        Val::Null
    );
    assert_eq!(
        eval_with("coalesce(subtotal, 0) + 1", json!({ "subtotal": null })).unwrap(),
        dec("1")
    );
    assert_eq!(
        eval_with("subtotal == null", json!({ "subtotal": null })).unwrap(),
        Val::Bool(true)
    );
    assert_eq!(
        eval("1 / 0"),
        Val::Null,
        "division by zero is null, not a panic"
    );
    assert_eq!(eval("1 % 0"), Val::Null);
}

#[test]
fn ordering_with_null_is_unknown_and_counts_as_false() {
    let r = json!({ "subtotal": null });
    assert_eq!(
        eval_with("if(subtotal > 5, 'big', 'small')", r.clone()).unwrap(),
        Val::Str("small".into())
    );
    assert_eq!(eval_with("not (subtotal > 5)", r).unwrap(), Val::Bool(true));
}

#[test]
fn missing_field_is_reported_not_guessed() {
    let err = eval_with("subtotal + 1", json!({})).unwrap_err();
    assert_eq!(err.0, "subtotal");
}

#[test]
fn text_functions() {
    assert_eq!(eval("upper('abc')"), Val::Str("ABC".into()));
    assert_eq!(eval("lower('ABC')"), Val::Str("abc".into()));
    assert_eq!(eval("trim('  a b ')"), Val::Str("a b".into()));
    assert_eq!(eval("len('héllo')"), dec("5"));
    assert_eq!(eval("concat('a', 1, 'b')"), Val::Str("a1b".into()));
    assert_eq!(eval("min(3, 1, 2)"), dec("1"));
    assert_eq!(eval("max(3, 1, 2)"), dec("3"));
}

#[test]
fn date_arithmetic() {
    let r = json!({ "placed_on": "2026-12-01" });
    assert_eq!(
        eval_with("placed_on + 30", r.clone()).unwrap(),
        Val::Date(time::Date::from_calendar_date(2026, time::Month::December, 31).unwrap())
    );
    assert_eq!(
        eval_with("placed_on - 1", r.clone()).unwrap(),
        Val::Date(time::Date::from_calendar_date(2026, time::Month::November, 30).unwrap())
    );
    assert_eq!(
        eval_with(
            "days_between(placed_on, today())",
            json!({ "placed_on": "2026-11-21" })
        )
        .unwrap(),
        dec("10")
    );
    assert_eq!(
        eval_with("year(placed_on)", r.clone()).unwrap(),
        dec("2026")
    );
    assert_eq!(eval_with("month(placed_on)", r.clone()).unwrap(), dec("12"));
    assert_eq!(eval_with("day(placed_on)", r).unwrap(), dec("1"));
    assert_eq!(eval("today() - today()"), dec("0"));
}

#[test]
fn user_function_reads_the_caller() {
    assert_eq!(eval("user()"), Val::Str("u-1".into()));
}

#[test]
fn refs_and_clock_dependence_are_reported() {
    let e = Expr::parse("round(subtotal * tax_rate, 2) + coalesce(subtotal, 0)").unwrap();
    assert_eq!(e.refs(), ["subtotal", "tax_rate"]);
    assert!(!e.uses_now());
    assert!(
        Expr::parse("days_between(created_at, today())")
            .unwrap()
            .uses_now()
    );
    assert!(Expr::parse("now() == null").unwrap().uses_now());
}

#[test]
fn static_types() {
    let m = model();
    let ty = |s: &str| Expr::parse(s).unwrap().infer(&m);
    assert_eq!(ty("subtotal * 2").unwrap(), Ty::Num);
    assert_eq!(ty("concat(number, '-', status)").unwrap(), Ty::Str);
    assert_eq!(ty("placed_on + 30").unwrap(), Ty::Date);
    assert_eq!(ty("subtotal > 1 and note != null").unwrap(), Ty::Bool);
    assert_eq!(ty("today() - placed_on").unwrap(), Ty::Num);
}

#[test]
fn type_errors_unknown_fields_and_wrong_arity_are_rejected() {
    let m = model();
    let bad = |s: &str| {
        Expr::parse(s)
            .and_then(|e| e.infer(&m))
            .expect_err(&format!("`{s}` must be rejected"))
    };
    assert!(
        bad("subtotl + 1").msg.contains("subtotal"),
        "suggests the near field"
    );
    assert!(bad("subtotal + 'x'").msg.len() > 3);
    assert!(bad("round(subtotal, 2, 3)").msg.len() > 3);
    assert!(bad("upper(1, 2)").msg.len() > 3);
    assert!(
        bad("number * 2").msg.len() > 3,
        "text times a number is a type error"
    );
}

#[test]
fn the_function_set_is_closed() {
    let m = model();
    for src in [
        "system('rm -rf /')",
        "pg_sleep(10)",
        "http_get('http://x')",
        "read_file('/etc/passwd')",
        "eval('1')",
    ] {
        let r = Expr::parse(src).and_then(|e| e.infer(&m));
        assert!(r.is_err(), "`{src}` must be rejected");
    }
}

#[test]
fn garbage_is_a_parse_error_with_a_position() {
    for src in [
        "",
        "1 +",
        "(1",
        "1 2",
        "'open",
        "a ? b : c",
        "1 = 1",
        "{1}",
        "@",
    ] {
        let e = Expr::parse(src).expect_err(&format!("`{src}` must not parse"));
        assert!(e.pos <= src.chars().count() + 1);
        assert!(!e.msg.is_empty());
    }
}

#[test]
fn length_limit_is_enforced() {
    let ok = format!("1{}", " + 1".repeat(100));
    assert!(Expr::parse(&ok).is_ok());
    let long = format!("1{}", " + 1".repeat(600));
    assert!(long.chars().count() > 2000);
    assert!(Expr::parse(&long).unwrap_err().msg.contains("2000"));
}

#[test]
fn deep_nesting_does_not_overflow_the_stack() {
    let src = format!("{}1{}", "(".repeat(900), ")".repeat(900));
    // Either parses or is rejected with an error; it must never crash the process.
    let _ = Expr::parse(&src);
    let src = format!("{}1", "-".repeat(1500));
    let _ = Expr::parse(&src);
    let src = format!("{}true", "not ".repeat(450));
    let _ = Expr::parse(&src);
}

#[test]
fn eval_for_writes_exact_decimal_strings_at_the_field_scale() {
    let m = model();
    let total = m.fields.get("total").unwrap();
    let r = rec(json!({ "subtotal": "100.10", "tax_rate": "20" }));
    let cx = EvalCtx {
        rec: &r,
        model: &m,
        user: None,
        now: OffsetDateTime::from_unix_timestamp(0).unwrap(),
    };
    let e =
        Expr::parse("round(coalesce(subtotal, 0) * (1 + coalesce(tax_rate, 0) / 100), 2)").unwrap();
    assert_eq!(e.eval_for(&cx, total).unwrap(), json!("120.12"));
    // scale is applied even when the result has fewer digits
    let e = Expr::parse("5").unwrap();
    assert_eq!(e.eval_for(&cx, total).unwrap(), json!("5.00"));
    // null stays null
    let e = Expr::parse("subtotal * null").unwrap();
    assert_eq!(e.eval_for(&cx, total).unwrap(), Value::Null);
    // a date field gets an ISO date
    let due = m.fields.get("due_on").unwrap();
    let r2 = rec(json!({ "placed_on": "2026-12-01" }));
    let cx2 = EvalCtx { rec: &r2, ..cx };
    let e = Expr::parse("placed_on + 30").unwrap();
    assert_eq!(e.eval_for(&cx2, due).unwrap(), json!("2026-12-31"));
}

#[test]
fn the_fixture_computed_fields_validate_and_are_stored_or_virtual() {
    let m = model();
    assert!(m.fields["total"].is_stored());
    assert!(m.fields["due_on"].is_stored());
    assert!(!m.fields["label"].is_stored(), "label is virtual");
}
