//! The definition validator: the good fixture passes, and each class of mistake is reported with
//! a stable code and an exact path. One run reports every problem, not only the first.
mod common;

use sotun_model::{AppDef, validate_app, validate_apps};
use sotun_types::FieldError;

fn fixture_yaml() -> String {
    std::fs::read_to_string(common::fixtures().join("shop/app.yaml")).unwrap()
}

/// Load the fixture text with one replacement applied; `None` = the YAML itself did not parse.
fn mutate(from: &str, to: &str) -> Result<AppDef, String> {
    let src = fixture_yaml();
    assert!(src.contains(from), "fixture no longer contains `{from}`");
    serde_yaml::from_str::<AppDef>(&src.replacen(from, to, 1)).map_err(|e| e.to_string())
}

fn errors(app: &AppDef) -> Vec<FieldError> {
    match validate_app(app, "shop") {
        Ok(()) => vec![],
        Err(e) => e.errors,
    }
}

fn expect_code(from: &str, to: &str, code: &str) {
    let app = mutate(from, to).unwrap_or_else(|e| panic!("`{to}` must parse as YAML: {e}"));
    let errs = errors(&app);
    assert!(
        errs.iter().any(|e| e.code == code),
        "mutation `{from}` -> `{to}`: expected `{code}`, got {:?}",
        errs.iter().map(|e| (&e.code, &e.path)).collect::<Vec<_>>()
    );
    for e in &errs {
        assert!(
            e.path.starts_with("shop") || e.path.starts_with('/'),
            "path `{}`",
            e.path
        );
        assert!(!e.message.is_empty());
    }
}

#[test]
fn the_fixture_is_valid() {
    let app = common::shop();
    assert_eq!(app.models.len(), 4);
    assert!(validate_apps(&[app]).is_ok());
}

#[test]
fn unknown_field_type_is_a_yaml_error_not_a_panic() {
    assert!(mutate("{ type: bool, default: false }", "{ type: boolean }").is_err());
}

#[test]
fn enum_needs_values_and_a_valid_default() {
    expect_code(
        "default: draft, readonly: true",
        "default: nope, readonly: true",
        "definition.bad_default",
    );
}

#[test]
fn reference_target_must_exist() {
    expect_code(
        "to: customer, on_delete: restrict",
        "to: custmer, on_delete: restrict",
        "definition.unknown_model",
    );
}

#[test]
fn computed_field_expression_is_type_checked() {
    expect_code(
        "compute: \"placed_on + 30\"",
        "compute: \"placed_on + 'x'\"",
        "definition.bad_compute",
    );
    expect_code(
        "compute: \"placed_on + 30\"",
        "compute: \"nofield + 30\"",
        "definition.bad_compute",
    );
}

#[test]
fn a_clock_dependent_expression_cannot_be_stored() {
    let app = mutate(
        "compute: \"placed_on + 30\", stored: true",
        "compute: \"today() + 30\", stored: true",
    )
    .unwrap();
    assert!(!errors(&app).is_empty());
}

#[test]
fn computed_fields_must_not_form_a_cycle() {
    let app = mutate(
        "label:     { type: string, compute: \"concat(number, ' / ', status)\" }",
        "label:     { type: string, compute: \"concat(note, ' / ', status)\" }\n      note2:     { type: string, compute: \"label\" }",
    )
    .unwrap();
    // not a cycle: label -> note, note2 -> label
    assert!(errors(&app).is_empty(), "{:?}", errors(&app));
    let app = mutate(
        "label:     { type: string, compute: \"concat(number, ' / ', status)\" }",
        "label:     { type: string, compute: \"concat(note2, 'x')\" }\n      note2:     { type: string, compute: \"label\" }",
    )
    .unwrap();
    assert!(
        errors(&app).iter().any(|e| e.code.contains("cycle")),
        "{:?}",
        errors(&app)
    );
}

#[test]
fn constraint_filters_are_checked_against_the_model() {
    expect_code(
        "check: { subtotal: { gte: 0 } }",
        "check: { subtotl: { gte: 0 } }",
        "filter.unknown_field",
    );
}

#[test]
fn workflow_states_and_fields_are_checked() {
    expect_code("to: placed", "to: plced", "workflow.unknown_state");
    expect_code(
        "final: [paid, cancelled]",
        "final: [paid, cancelled, nothing]",
        "workflow.unknown_state",
    );
    expect_code("field: status", "field: stat", "definition.unknown_field");
}

#[test]
fn final_states_cannot_have_outgoing_transitions() {
    expect_code(
        "from: placed\n        to: paid",
        "from: [placed, paid]\n        to: paid",
        "workflow.leaves_final",
    );
}

#[test]
fn workflow_state_field_must_be_readonly() {
    expect_code(
        "default: draft, readonly: true,",
        "default: draft,",
        "workflow.state_not_readonly",
    );
}

#[test]
fn report_fields_must_be_stored_and_known() {
    expect_code(
        "group_by: [status]",
        "group_by: [statuz]",
        "report.bad_group",
    );
    expect_code(
        "{ op: sum, field: total }",
        "{ op: sum, field: label }",
        "report.bad_field",
    );
    expect_code(
        "{ op: sum, field: total }",
        "{ op: sum, field: nothing }",
        "report.bad_field",
    );
}

#[test]
fn report_sort_must_name_an_output_column() {
    expect_code(
        "sort: [status]\n    totals",
        "sort: [bogus]\n    totals",
        "report.bad_sort",
    );
}

#[test]
fn money_scale_is_bounded() {
    expect_code(
        "credit_limit: { type: money, scale: 2",
        "credit_limit: { type: money, scale: 40",
        "definition.bad_scale",
    );
}

#[test]
fn identifiers_that_are_not_snake_case_are_rejected() {
    let app = mutate(
        "  customer:\n    title: { en: Customer }",
        "  Customer:\n    title: { en: Customer }",
    )
    .unwrap();
    assert!(!errors(&app).is_empty());
}

#[test]
fn reserved_names_cannot_be_fields() {
    expect_code(
        "      note:      { type: text }\n  tag:",
        "      note:      { type: text }\n      created_at: { type: date }\n  tag:",
        "definition.bad_field_key",
    );
}

#[test]
fn every_problem_is_reported_in_one_run() {
    let src = fixture_yaml()
        .replacen(
            "to: customer, on_delete: restrict",
            "to: custmer, on_delete: restrict",
            1,
        )
        .replacen("to: placed", "to: plced", 1)
        .replacen("group_by: [status]", "group_by: [statuz]", 1);
    let app: AppDef = serde_yaml::from_str(&src).unwrap();
    let codes: Vec<String> = errors(&app).into_iter().map(|e| e.code).collect();
    assert!(codes.len() >= 3, "{codes:?}");
}

#[test]
fn two_apps_cannot_share_a_name() {
    let a = common::shop();
    let b = common::shop();
    assert!(validate_apps(&[a, b]).is_err());
}

#[test]
fn fulltext_must_name_real_text_fields_once() {
    // the fixture lists `fulltext: [name, secret_note]` on customer and `[number, note]` on order
    expect_code(
        "fulltext: [name, secret_note]",
        "fulltext: [name, secrt_note]",
        "definition.bad_fulltext",
    );
    // a bool is not searchable text
    expect_code(
        "fulltext: [name, secret_note]",
        "fulltext: [name, vip]",
        "definition.bad_fulltext",
    );
    // a virtual computed field has no column to index
    expect_code(
        "fulltext: [number, note]",
        "fulltext: [number, label]",
        "definition.bad_fulltext",
    );
    expect_code(
        "fulltext: [name, secret_note]",
        "fulltext: [name, name]",
        "definition.bad_fulltext",
    );
}

#[test]
fn platform_names_and_route_segments_are_reserved_app_keys() {
    // API-2: an app called `files` or `members` would be hidden behind the platform's own routes
    for key in sotun_model::RESERVED_APP_KEYS {
        expect_code(
            "app: shop",
            &format!("app: {key}"),
            "definition.reserved_app",
        );
    }
}
