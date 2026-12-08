//! CSV/JSON import and export against the `shop` fixture (pure, no database).
use std::path::PathBuf;

use serde_json::{Value, json};
use sotun_io::{Format, MAX_IMPORT_ROWS, Record, export_columns, parse, write_csv};
use sotun_model::{AppDef, ModelDef};

fn shop() -> AppDef {
    let dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../sotun-model/tests/fixtures/apps/shop");
    sotun_model::load_app(&dir).expect("load shop fixture")
}

fn model(app: &AppDef, name: &str) -> ModelDef {
    app.models[name].clone()
}

fn rec(v: Value) -> Record {
    v.as_object().unwrap().clone()
}

#[test]
fn format_parse() {
    assert_eq!(Format::parse("csv").unwrap(), Format::Csv);
    assert_eq!(Format::parse("json").unwrap(), Format::Json);
    assert_eq!(Format::Csv.as_str(), "csv");
    let e = Format::parse("xlsx").unwrap_err();
    assert_eq!(e.status, 422);
    assert_eq!(e.errors[0].path, "/format");
}

#[test]
fn export_columns_are_id_stored_computed_then_timestamps() {
    let app = shop();
    let cols = export_columns(&model(&app, "order"), None);
    assert_eq!(cols[0], "id");
    for c in [
        "number", "customer", "status", "subtotal", "total", "due_on", "label",
    ] {
        assert!(cols.contains(&c.to_string()), "missing {c} in {cols:?}");
    }
    assert!(cols.contains(&"created_at".to_string()));
    assert!(cols.contains(&"updated_at".to_string()));
}

#[test]
fn export_columns_respect_the_readable_list() {
    let app = shop();
    let readable = vec!["name".to_string(), "email".to_string()];
    let cols = export_columns(&model(&app, "customer"), Some(&readable));
    assert!(!cols.contains(&"secret_note".to_string()));
    assert!(!cols.contains(&"credit_limit".to_string()));
    assert!(cols.contains(&"name".to_string()));
}

#[test]
fn csv_export_guards_formula_cells_and_quotes() {
    let cols = vec!["name".to_string(), "note".to_string(), "n".to_string()];
    let rows = vec![
        rec(json!({"name": "=SUM(A1)", "note": "say \"hi\", ok", "n": 5})),
        rec(json!({"name": "@cmd", "note": "+1+cmd|'/c calc'!A0", "n": null})),
        rec(json!({"name": "-2", "note": "plain", "n": true})),
        rec(json!({"name": "-2+3", "note": "+1.50", "n": 0})),
    ];
    let csv = write_csv(&cols, &rows).unwrap();
    let mut r = csv::Reader::from_reader(csv.as_bytes());
    let got: Vec<Vec<String>> = r
        .records()
        .map(|x| x.unwrap().iter().map(String::from).collect())
        .collect();
    assert_eq!(got[0], vec!["'=SUM(A1)", "say \"hi\", ok", "5"]);
    assert_eq!(got[1], vec!["'@cmd", "'+1+cmd|'/c calc'!A0", ""]);
    // a plain signed number is data and stays as written; a signed expression is guarded
    assert_eq!(got[2], vec!["-2", "plain", "true"]);
    assert_eq!(got[3], vec!["'-2+3", "+1.50", "0"]);
}

#[test]
fn csv_import_undoes_the_formula_guard() {
    let app = shop();
    let c = model(&app, "customer");
    let p = parse(
        &c,
        Format::Csv,
        "name,email\n'=evil(),a@example.com\n'plain text,b@example.com\n",
    )
    .unwrap();
    let r0 = p.rows[0].fields.as_ref().unwrap();
    assert_eq!(r0["name"], "=evil()");
    // a leading quote that is not guarding a formula stays as written
    let r1 = p.rows[1].fields.as_ref().unwrap();
    assert_eq!(r1["name"], "'plain text");
}

#[test]
fn csv_roundtrip_export_then_import() {
    let app = shop();
    let c = model(&app, "customer");
    let id = "0b0b0b0b-0b0b-4b0b-8b0b-0b0b0b0b0b0b";
    let rows = vec![rec(json!({
        "id": id, "name": "=Ada", "email": "ada@example.com", "credit_limit": "10.50",
        "vip": true, "created_at": "2026-12-08T00:00:00Z", "updated_at": "2026-12-08T00:00:00Z"
    }))];
    let cols = export_columns(&c, None);
    let csv = write_csv(&cols, &rows).unwrap();
    let p = parse(&c, Format::Csv, &csv).unwrap();
    assert!(
        p.ignored_columns.contains(&"created_at".to_string()),
        "{:?}",
        p.ignored_columns
    );
    let r = p.rows[0].fields.as_ref().unwrap();
    assert_eq!(r["id"], id);
    assert_eq!(r["name"], "=Ada");
    assert_eq!(r["credit_limit"], "10.50", "money stays decimal text");
    assert_eq!(r["vip"], true);
    assert!(!r.contains_key("created_at"));
}

#[test]
fn csv_row_numbers_start_at_two_and_errors_are_per_row() {
    let app = shop();
    let c = model(&app, "customer");
    let p = parse(
        &c,
        Format::Csv,
        "name,credit_limit,vip\nAda,1.5,yes\nBob,1,000.50,x\nCy,abc,maybe\nDee,,\n",
    )
    .unwrap();
    assert_eq!(p.rows.len(), 4);
    assert_eq!(p.rows[0].row, 2);
    assert!(p.rows[0].fields.is_ok());
    let r0 = p.rows[0].fields.as_ref().unwrap();
    assert_eq!(r0["vip"], true);
    assert_eq!(r0["credit_limit"], "1.5");
    // a cell with a thousands separator splits the row: not silently accepted
    // (`1,000.50` becomes two cells, the row has the wrong shape or a bad value)
    let bad = p.rows[2].fields.as_ref().unwrap_err();
    let paths: Vec<&str> = bad.iter().map(|e| e.path.as_str()).collect();
    assert!(
        paths.contains(&"/credit_limit") && paths.contains(&"/vip"),
        "{paths:?}"
    );
    assert!(bad.iter().all(|e| e.code == "import.bad_value"));
    // empty cells are left out of the record rather than written as empty strings
    let r3 = p.rows[3].fields.as_ref().unwrap();
    assert_eq!(r3.get("name").unwrap(), "Dee");
    assert!(!r3.contains_key("credit_limit"), "{r3:?}");
}

#[test]
fn csv_unknown_and_duplicate_columns_fail_the_whole_file_with_a_hint() {
    let app = shop();
    let c = model(&app, "customer");
    let e = parse(&c, Format::Csv, "name,emial\nAda,a@example.com\n").unwrap_err();
    assert_eq!(e.status, 422);
    assert_eq!(e.errors[0].code, "import.unknown_column");
    assert_eq!(e.errors[0].path, "/columns/emial");
    assert!(
        e.errors[0].hint.as_deref().unwrap_or("").contains("email"),
        "{:?}",
        e.errors[0].hint
    );

    let e = parse(&c, Format::Csv, "name,name\nA,B\n").unwrap_err();
    assert_eq!(e.status, 422);
    assert!(!e.errors.is_empty());
}

#[test]
fn computed_and_readonly_columns_are_ignored_not_errors() {
    let app = shop();
    let o = model(&app, "order");
    let p = parse(
        &o,
        Format::Csv,
        "number,total,status,label\nA-1,5.00,paid,x\n",
    )
    .unwrap();
    assert_eq!(p.columns, vec!["number".to_string()]);
    for c in ["total", "status", "label"] {
        assert!(p.ignored_columns.contains(&c.to_string()), "{c}");
    }
    assert_eq!(p.rows[0].fields.as_ref().unwrap().len(), 1);
}

#[test]
fn csv_bom_and_empty_inputs() {
    let app = shop();
    let c = model(&app, "customer");
    let p = parse(&c, Format::Csv, "\u{feff}name\nAda\n").unwrap();
    assert_eq!(p.rows[0].fields.as_ref().unwrap()["name"], "Ada");
    assert!(parse(&c, Format::Csv, "").is_err());
    let header_only = parse(&c, Format::Csv, "name\n").unwrap();
    assert!(header_only.rows.is_empty());
}

#[test]
fn bad_uuid_and_bad_decimal_are_row_errors() {
    let app = shop();
    let o = model(&app, "order");
    let p = parse(&o, Format::Csv, "id,number,subtotal,customer\nnope,A,1,x\n").unwrap();
    let errs = p.rows[0].fields.as_ref().unwrap_err();
    let paths: Vec<&str> = errs.iter().map(|e| e.path.as_str()).collect();
    assert!(
        paths.contains(&"/id") && paths.contains(&"/customer"),
        "{paths:?}"
    );
    // money text is kept as written, never converted to a float
    let p = parse(
        &o,
        Format::Csv,
        "number,subtotal\nA,0.10\nB,-3\nC,.5\nD,1e3\n",
    )
    .unwrap();
    assert_eq!(p.rows[0].fields.as_ref().unwrap()["subtotal"], "0.10");
    assert_eq!(p.rows[1].fields.as_ref().unwrap()["subtotal"], "-3");
    assert!(p.rows[2].fields.is_err(), "`.5` is not accepted");
    assert!(
        p.rows[3].fields.is_err(),
        "exponent notation is not accepted"
    );
}

#[test]
fn json_array_and_items_wrapper() {
    let app = shop();
    let c = model(&app, "customer");
    let a = parse(
        &c,
        Format::Json,
        r#"[{"name":"Ada"},{"name":"Bob","vip":true}]"#,
    )
    .unwrap();
    assert_eq!(a.rows.len(), 2);
    assert_eq!(a.rows[0].row, 1, "JSON rows are 1-based array positions");
    let b = parse(&c, Format::Json, r#"{"items":[{"name":"Ada"}]}"#).unwrap();
    assert_eq!(b.rows.len(), 1);
    assert!(parse(&c, Format::Json, "not json").is_err());
    assert!(parse(&c, Format::Json, r#"{"nope":1}"#).is_err());
}

#[test]
fn json_rows_must_be_objects_and_ids_must_be_uuids() {
    let app = shop();
    let c = model(&app, "customer");
    let p = parse(&c, Format::Json, r#"[1,{"name":"A","id":7},{"name":"B","id":null},{"name":"C","id":"0b0b0b0b-0b0b-4b0b-8b0b-0b0b0b0b0b0b"}]"#).unwrap();
    assert_eq!(
        p.rows[0].fields.as_ref().unwrap_err()[0].code,
        "import.bad_row"
    );
    assert_eq!(p.rows[1].fields.as_ref().unwrap_err()[0].path, "/id");
    let r2 = p.rows[2].fields.as_ref().unwrap();
    assert!(!r2.contains_key("id"), "a null id means create");
    assert!(p.rows[3].fields.is_ok());
}

#[test]
fn json_unknown_field_fails_the_file_but_system_fields_are_ignored() {
    let app = shop();
    let c = model(&app, "customer");
    let e = parse(&c, Format::Json, r#"[{"name":"A","bogus":1}]"#).unwrap_err();
    assert_eq!(e.errors[0].code, "import.unknown_column");
    let p = parse(
        &c,
        Format::Json,
        r#"[{"name":"A","created_at":"x","version":3}]"#,
    )
    .unwrap();
    assert!(p.ignored_columns.contains(&"created_at".to_string()));
    assert!(!p.rows[0].fields.as_ref().unwrap().contains_key("version"));
}

#[test]
fn row_and_size_limits() {
    let app = shop();
    let c = model(&app, "customer");
    let mut csv = String::from("name\n");
    for i in 0..=MAX_IMPORT_ROWS {
        csv.push_str(&format!("n{i}\n"));
    }
    let e = parse(&c, Format::Csv, &csv).unwrap_err();
    assert_eq!(e.status, 422);
    let items: Vec<Value> = (0..=MAX_IMPORT_ROWS)
        .map(|i| json!({"name": format!("n{i}")}))
        .collect();
    assert!(parse(&c, Format::Json, &serde_json::to_string(&items).unwrap()).is_err());
    let ok: Vec<Value> = (0..MAX_IMPORT_ROWS)
        .map(|i| json!({"name": format!("n{i}")}))
        .collect();
    assert_eq!(
        parse(&c, Format::Json, &serde_json::to_string(&ok).unwrap())
            .unwrap()
            .rows
            .len(),
        MAX_IMPORT_ROWS
    );
    let huge = format!("name\n{}", "x".repeat(6 * 1024 * 1024));
    assert_eq!(
        parse(&c, Format::Csv, &huge).unwrap_err().errors[0].code,
        "import.too_large"
    );
}
