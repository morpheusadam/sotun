//! Parent links, roll-ups and `ref_where`: the ledger fixture passes, and each mistake is reported
//! with its stable code at the right path.
mod common;
use sotun_model::{AppDef, validate_app};
use sotun_types::FieldError;
fn ledger_yaml() -> String {
    std::fs::read_to_string(common::fixtures().join("ledger/app.yaml")).unwrap()
}
fn errors_after(from: &str, to: &str) -> Vec<FieldError> {
    let src = ledger_yaml();
    assert!(src.contains(from), "fixture no longer contains `{from}`");
    let app: AppDef = serde_yaml::from_str(&src.replacen(from, to, 1))
        .unwrap_or_else(|e| panic!("`{to}` must parse as YAML: {e}"));
    match validate_app(&app, "ledger") {
        Ok(()) => vec![],
        Err(e) => e.errors,
    }
}
/// The mutation reports `code` at a path containing `path_end`.
fn expect(from: &str, to: &str, code: &str, path_end: &str) {
    let errs = errors_after(from, to);
    assert!(
        errs.iter()
            .any(|e| e.code == code && e.path.contains(path_end)),
        "mutation `{from}` -> `{to}`: expected `{code}` at `{path_end}`, got {:?}",
        errs.iter().map(|e| (&e.code, &e.path)).collect::<Vec<_>>()
    );
    assert!(errs.iter().all(|e| !e.message.is_empty()));
}
#[test]
fn the_ledger_fixture_is_valid() {
    let app = sotun_model::load_app(&common::fixtures().join("ledger")).expect("load ledger");
    assert_eq!(app.models.len(), 3);
    let line = &app.models["line"];
    let pd = line.parent.as_ref().expect("line has a parent");
    assert_eq!(pd.field, "entry");
    assert_eq!(pd.inherit.len(), 2);
    assert!(app.models["entry"].fields["total"].rollup.is_some());
    assert!(line.fields["account"].ref_where.is_some());
    if let Err(e) = validate_app(&app, "ledger") {
        panic!("{:?}", e.errors);
    }
}
// --- bad_parent
#[test]
fn the_parent_field_must_be_a_required_ref() {
    expect(
        "entry:   { type: ref, to: entry, required: true }",
        "entry:   { type: ref, to: entry }",
        "definition.bad_parent",
        "/parent/field",
    );
    expect(
        "entry:   { type: ref, to: entry, required: true }",
        "entry:   { type: string, required: true }",
        "definition.bad_parent",
        "/parent/field",
    );
}
#[test]
fn inherit_needs_the_same_type_and_enough_decimal_places() {
    expect(
        "rate:    { type: decimal, scale: 4 }",
        "rate:    { type: string }",
        "definition.bad_parent",
        "/parent/inherit/rate",
    );
    expect(
        "rate:    { type: decimal, scale: 4 }",
        "rate:    { type: decimal, scale: 2 }",
        "definition.bad_parent",
        "/parent/inherit/rate",
    );
}
#[test]
fn inherit_cannot_copy_a_roll_up_or_the_parent_field() {
    expect(
        "inherit: { date: date, rate: rate }",
        "inherit: { date: date, rate: rate, amount: total }",
        "definition.bad_parent",
        "/parent/inherit/amount",
    );
    expect(
        "inherit: { date: date, rate: rate }",
        "inherit: { date: date, rate: rate, entry: memo }",
        "definition.bad_parent",
        "/parent/inherit/entry",
    );
}
#[test]
fn a_stored_computed_field_cannot_read_an_inherited_field() {
    expect(
        "memo:    { type: string, max: 100 }",
        "memo:    { type: string, max: 100 }\n      later:   { type: date, compute: \"date + 1\", stored: true }",
        "definition.bad_parent",
        "/fields/later/compute",
    );
}
// --- bad_rollup
#[test]
fn a_roll_up_must_be_readonly_and_numeric() {
    expect(
        "line_count: { type: int, readonly: true,",
        "line_count: { type: int,",
        "definition.bad_rollup",
        "/rollup",
    );
    expect(
        "line_count: { type: int, readonly: true,",
        "line_count: { type: string, readonly: true,",
        "definition.bad_rollup",
        "/rollup",
    );
}
#[test]
fn a_roll_up_needs_a_via_that_points_back() {
    expect(
        "via: entry, sum: amount",
        "via: account, sum: amount",
        "definition.bad_rollup",
        "/rollup/via",
    );
}
#[test]
fn a_sum_cannot_round_chain_or_read_an_inherited_field() {
    expect(
        "amount:  { type: money, scale: 2 }",
        "amount:  { type: money, scale: 4 }",
        "definition.bad_rollup",
        "/rollup/sum",
    );
    expect(
        "via: entry, sum: amount",
        "via: entry, sum: rate",
        "definition.bad_rollup",
        "/rollup/sum",
    );
}
#[test]
fn a_stored_computed_field_cannot_read_a_roll_up() {
    expect(
        "memo:       { type: string, max: 100 }",
        "memo:       { type: string, max: 100 }\n      doubled:    { type: money, scale: 2, compute: \"coalesce(total, 0) * 2\", stored: true }",
        "definition.bad_rollup",
        "/fields/doubled/compute",
    );
}
// --- constraint_variable
#[test]
fn editable_when_and_ref_where_cannot_use_variables() {
    expect(
        "editable_when: { status: { eq: draft } }",
        "editable_when: { date: { gte: \"$today\" } }",
        "definition.constraint_variable",
        "/parent/editable_when",
    );
    expect(
        "ref_where: { active: { eq: true } }",
        "ref_where: { name: { eq: \"$user\" } }",
        "definition.constraint_variable",
        "/ref_where",
    );
}
// --- not_applicable
#[test]
fn messages_need_their_condition() {
    expect(
        "editable_when: { status: { eq: draft } }\n      locked_message",
        "locked_message",
        "definition.not_applicable",
        "/parent/locked_message",
    );
    expect(
        "ref_where: { active: { eq: true } }, ",
        "",
        "definition.not_applicable",
        "/ref_message",
    );
}
// --- unknown_field
#[test]
fn unknown_fields_are_named() {
    expect(
        "field: entry",
        "field: entri",
        "definition.unknown_field",
        "/parent/field",
    );
    expect(
        "inherit: { date: date, rate: rate }",
        "inherit: { date: day, rate: rate }",
        "definition.unknown_field",
        "/parent/inherit/date",
    );
    expect(
        "editable_when: { status: { eq: draft } }",
        "editable_when: { stage: { eq: draft } }",
        "filter.unknown_field",
        "/parent/editable_when/stage",
    );
}
// --- unknown_model
#[test]
fn a_roll_up_from_an_unknown_model_is_named() {
    expect(
        "from: line, via: entry, sum: amount",
        "from: lines, via: entry, sum: amount",
        "definition.unknown_model",
        "/rollup/from",
    );
}
