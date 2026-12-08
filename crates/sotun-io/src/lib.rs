//! # sotun-io
//!
//! File formats for bulk import and export of one model's records. Pure: no database, no kernel.
//! The engine (`sotun-engine`) turns [`Parsed`] rows into creates and updates.
//!
//! * **Export**: [`export_columns`] picks the columns, [`write_csv`] renders rows. CSV cells that a
//!   spreadsheet could read as a formula get a leading `'` (undone on import).
//! * **Import**: [`parse`] reads CSV (header row, comma separated, UTF-8) or JSON (an array of
//!   objects, or `{ "items": [...] }`) and returns one result per row: the record to write, or the
//!   field errors of that row. Problems that affect the whole file (unknown or duplicate column, too
//!   many rows) fail the call with a 422.
//!
//! Columns: the writable fields of the model plus `id` are kept. System columns (`created_at`,
//! `version`, ...) and computed or read-only fields are ignored and listed in
//! [`Parsed::ignored_columns`], so a file produced by an export can be imported again. Any other
//! column is an error with a did-you-mean hint.

use std::collections::HashSet;

use serde_json::{Map, Value};
use sotun_model::{FieldDef, FieldType, ModelDef, system_column_type};
use sotun_types::{Error, FieldError, Result};
use uuid::Uuid;

pub type Record = Map<String, Value>;

/// Most rows one import call accepts.
pub const MAX_IMPORT_ROWS: usize = 5000;
/// Largest import payload in bytes.
pub const MAX_IMPORT_BYTES: usize = 5 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Csv,
    Json,
}

impl Format {
    pub fn parse(s: &str) -> Result<Format> {
        match s {
            "csv" => Ok(Format::Csv),
            "json" => Ok(Format::Json),
            other => Err(Error::validation(vec![
                FieldError::new(
                    "/format",
                    "validation.enum",
                    format!("unknown format `{other}`"),
                )
                .hint("use `csv` or `json`"),
            ])),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Json => "json",
        }
    }
}

/// One row of an import file.
#[derive(Debug, Clone)]
pub struct ImportRow {
    /// 1-based position in the file (CSV: the header is row 1, so data starts at 2; JSON: array index + 1).
    pub row: usize,
    /// The record to write, or why this row cannot be used.
    pub fields: std::result::Result<Record, Vec<FieldError>>,
}

#[derive(Debug, Clone)]
pub struct Parsed {
    /// Columns that will be used (`id` and writable fields).
    pub columns: Vec<String>,
    /// Columns present in the file that are ignored (system, computed, read-only).
    pub ignored_columns: Vec<String>,
    pub rows: Vec<ImportRow>,
}

fn is_writable(f: &FieldDef) -> bool {
    f.compute.is_none() && !f.readonly && f.ty != FieldType::One2many
}

// ---------------------------------------------------------------- export

/// Columns of an export: `id`, the model's readable stored and computed fields, `created_at`,
/// `updated_at`. One-to-many fields are left out; many-to-many ones are included as id lists.
pub fn export_columns(model: &ModelDef, readable: Option<&[String]>) -> Vec<String> {
    let ok = |name: &str| readable.is_none_or(|r| r.iter().any(|x| x == name));
    let mut cols = vec!["id".to_string()];
    for (k, f) in &model.fields {
        if f.ty == FieldType::One2many || !ok(k) {
            continue;
        }
        cols.push(k.clone());
    }
    cols.push("created_at".into());
    cols.push("updated_at".into());
    cols
}

fn needs_guard(s: &str) -> bool {
    let mut it = s.chars();
    match it.next() {
        Some('=' | '@' | '\t' | '\r') => true,
        // a plain signed number (`-2`, `+1.50`) is data; `+1+cmd|...` is a formula
        Some('+' | '-') => !is_decimal(s),
        _ => false,
    }
}

fn cell(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            if needs_guard(s) {
                format!("'{s}")
            } else {
                s.clone()
            }
        }
        Value::Array(a) => a
            .iter()
            .map(|x| match x {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join(";"),
        Value::Object(_) => v.to_string(),
    }
}

/// Render rows as CSV with a header row.
pub fn write_csv(columns: &[String], rows: &[Record]) -> Result<String> {
    let mut w = csv::Writer::from_writer(vec![]);
    let internal =
        |e: &dyn std::fmt::Display| Error::internal().detail(format!("csv write failed: {e}"));
    w.write_record(columns).map_err(|e| internal(&e))?;
    for r in rows {
        let line: Vec<String> = columns
            .iter()
            .map(|c| r.get(c).map(cell).unwrap_or_default())
            .collect();
        w.write_record(&line).map_err(|e| internal(&e))?;
    }
    let bytes = w.into_inner().map_err(|e| internal(&e.to_string()))?;
    String::from_utf8(bytes).map_err(|e| internal(&e))
}

// ---------------------------------------------------------------- import

fn file_error(path: impl Into<String>, code: &str, msg: impl Into<String>) -> Error {
    Error::validation(vec![FieldError::new(path, code, msg)])
}

enum Kind {
    Keep,
    Ignore,
}

/// Decide what to do with each file column; unknown or duplicate columns fail the whole file.
fn classify(model: &ModelDef, names: &[String]) -> Result<Vec<Kind>> {
    let mut errs: Vec<FieldError> = vec![];
    let mut seen: HashSet<&str> = HashSet::new();
    let mut kinds = vec![];
    let known: Vec<&str> = model
        .fields
        .iter()
        .filter(|(_, f)| is_writable(f))
        .map(|(k, _)| k.as_str())
        .chain(std::iter::once("id"))
        .collect();
    for n in names {
        if !seen.insert(n.as_str()) {
            errs.push(FieldError::new(
                format!("/columns/{n}"),
                "import.duplicate_column",
                format!("column `{n}` appears twice"),
            ));
            kinds.push(Kind::Ignore);
            continue;
        }
        if n == "id" {
            kinds.push(Kind::Keep);
        } else if let Some(f) = model.fields.get(n) {
            kinds.push(if is_writable(f) {
                Kind::Keep
            } else {
                Kind::Ignore
            });
        } else if system_column_type(n).is_some() {
            kinds.push(Kind::Ignore);
        } else {
            let hint = match sotun_model::util::suggest(n, known.iter().copied()) {
                Some(d) => format!("did you mean `{d}`?"),
                None => format!("columns of this model: {}", known.join(", ")),
            };
            errs.push(
                FieldError::new(
                    format!("/columns/{n}"),
                    "import.unknown_column",
                    format!("the model has no writable field `{n}`"),
                )
                .hint(hint),
            );
            kinds.push(Kind::Ignore);
        }
    }
    if errs.is_empty() {
        Ok(kinds)
    } else {
        Err(Error::validation(errs))
    }
}

fn bad(col: &str, msg: impl Into<String>) -> FieldError {
    FieldError::new(format!("/{col}"), "import.bad_value", msg)
}

fn is_decimal(s: &str) -> bool {
    let t = s.strip_prefix(['+', '-']).unwrap_or(s);
    let (int, frac) = match t.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (t, None),
    };
    !int.is_empty()
        && int.bytes().all(|b| b.is_ascii_digit())
        && frac.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()))
}

/// One CSV cell (already known to be non-empty) to a JSON value for field `f`.
fn coerce_cell(
    col: &str,
    f: Option<&FieldDef>,
    raw: &str,
) -> std::result::Result<Value, FieldError> {
    let Some(f) = f else {
        // the `id` column
        return Uuid::parse_str(raw.trim())
            .map(|u| Value::String(u.to_string()))
            .map_err(|_| bad(col, "expected a UUID"));
    };
    let t = raw.trim();
    match f.ty {
        FieldType::String
        | FieldType::Text
        | FieldType::Email
        | FieldType::Phone
        | FieldType::Url
        | FieldType::Enum => {
            let s = match raw.strip_prefix('\'') {
                Some(rest) if rest.starts_with(['=', '@', '+', '-', '\t', '\r']) => rest,
                _ => raw,
            };
            Ok(Value::String(s.to_string()))
        }
        FieldType::Int => t
            .parse::<i64>()
            .map(|n| Value::Number(n.into()))
            .map_err(|_| bad(col, format!("`{t}` is not a whole number"))),
        FieldType::Decimal | FieldType::Money => {
            if is_decimal(t) {
                Ok(Value::String(t.to_string()))
            } else {
                Err(bad(
                    col,
                    format!("`{t}` is not a decimal number (use a dot, no thousands separators)"),
                ))
            }
        }
        FieldType::Bool => match t.to_ascii_lowercase().as_str() {
            "true" | "yes" | "1" => Ok(Value::Bool(true)),
            "false" | "no" | "0" => Ok(Value::Bool(false)),
            _ => Err(bad(col, format!("`{t}` is not true/false"))),
        },
        FieldType::Date | FieldType::Datetime => Ok(Value::String(t.to_string())),
        FieldType::Ref | FieldType::File => Uuid::parse_str(t)
            .map(|u| Value::String(u.to_string()))
            .map_err(|_| bad(col, "expected a UUID")),
        FieldType::Many2many => {
            let mut out = vec![];
            for part in t.split(';').map(str::trim).filter(|p| !p.is_empty()) {
                match Uuid::parse_str(part) {
                    Ok(u) => out.push(Value::String(u.to_string())),
                    Err(_) => {
                        return Err(bad(
                            col,
                            format!("`{part}` is not a UUID (separate ids with `;`)"),
                        ));
                    }
                }
            }
            Ok(Value::Array(out))
        }
        FieldType::Json => {
            serde_json::from_str(t).map_err(|e| bad(col, format!("not valid JSON: {e}")))
        }
        FieldType::One2many => Err(bad(col, "one-to-many fields cannot be imported")),
    }
}

fn parse_csv(model: &ModelDef, data: &str) -> Result<Parsed> {
    let data = data.strip_prefix('\u{feff}').unwrap_or(data);
    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(true)
        .trim(csv::Trim::Headers)
        .from_reader(data.as_bytes());
    let headers: Vec<String> = rdr
        .headers()
        .map_err(|e| {
            file_error(
                "/data",
                "import.bad_csv",
                format!("cannot read the header row: {e}"),
            )
        })?
        .iter()
        .map(String::from)
        .collect();
    if headers.is_empty() || headers.iter().all(|h| h.is_empty()) {
        return Err(file_error(
            "/data",
            "import.empty",
            "the file has no header row",
        ));
    }
    let kinds = classify(model, &headers)?;
    let mut rows = vec![];
    for (i, rec) in rdr.records().enumerate() {
        let row = i + 2;
        if rows.len() >= MAX_IMPORT_ROWS {
            return Err(file_error(
                "/data",
                "import.too_many_rows",
                format!("at most {MAX_IMPORT_ROWS} rows per import; split the file"),
            ));
        }
        let rec = match rec {
            Ok(r) => r,
            Err(e) => {
                rows.push(ImportRow {
                    row,
                    fields: Err(vec![FieldError::new(
                        "",
                        "import.bad_row",
                        format!("cannot read the row: {e}"),
                    )]),
                });
                continue;
            }
        };
        if rec.len() > headers.len() {
            rows.push(ImportRow {
                row,
                fields: Err(vec![FieldError::new(
                    "",
                    "import.bad_row",
                    format!(
                        "the row has {} cells but the header has {}",
                        rec.len(),
                        headers.len()
                    ),
                )]),
            });
            continue;
        }
        let (mut out, mut errs) = (Record::new(), vec![]);
        for (idx, kind) in kinds.iter().enumerate() {
            if !matches!(kind, Kind::Keep) {
                continue;
            }
            let Some(raw) = rec.get(idx) else { continue };
            if raw.trim().is_empty() {
                continue;
            }
            let col = &headers[idx];
            match coerce_cell(col, model.fields.get(col), raw) {
                Ok(v) => {
                    out.insert(col.clone(), v);
                }
                Err(e) => errs.push(e),
            }
        }
        rows.push(ImportRow {
            row,
            fields: if errs.is_empty() { Ok(out) } else { Err(errs) },
        });
    }
    let columns = headers
        .iter()
        .zip(&kinds)
        .filter(|(_, k)| matches!(k, Kind::Keep))
        .map(|(h, _)| h.clone())
        .collect();
    let ignored_columns = headers
        .iter()
        .zip(&kinds)
        .filter(|(_, k)| matches!(k, Kind::Ignore))
        .map(|(h, _)| h.clone())
        .collect();
    Ok(Parsed {
        columns,
        ignored_columns,
        rows,
    })
}

fn parse_json(model: &ModelDef, data: &str) -> Result<Parsed> {
    let v: Value = serde_json::from_str(data)
        .map_err(|e| file_error("/data", "import.bad_json", format!("not valid JSON: {e}")))?;
    let items = match v {
        Value::Array(a) => a,
        Value::Object(mut o) => match o.remove("items") {
            Some(Value::Array(a)) => a,
            _ => {
                return Err(file_error(
                    "/data",
                    "import.bad_json",
                    "expected an array of objects or { \"items\": [...] }",
                ));
            }
        },
        _ => {
            return Err(file_error(
                "/data",
                "import.bad_json",
                "expected an array of objects or { \"items\": [...] }",
            ));
        }
    };
    if items.len() > MAX_IMPORT_ROWS {
        return Err(file_error(
            "/data",
            "import.too_many_rows",
            format!("at most {MAX_IMPORT_ROWS} rows per import; split the file"),
        ));
    }
    let mut names: Vec<String> = vec![];
    for it in &items {
        if let Value::Object(o) = it {
            for k in o.keys() {
                if !names.contains(k) {
                    names.push(k.clone());
                }
            }
        }
    }
    let kinds = classify(model, &names)?;
    let keep: HashSet<&str> = names
        .iter()
        .zip(&kinds)
        .filter(|(_, k)| matches!(k, Kind::Keep))
        .map(|(n, _)| n.as_str())
        .collect();
    let rows = items
        .iter()
        .enumerate()
        .map(|(i, it)| ImportRow {
            row: i + 1,
            fields: match it {
                Value::Object(o) => {
                    let mut out: Record = o
                        .iter()
                        .filter(|(k, _)| keep.contains(k.as_str()))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    // a numeric id or empty id is a mistake worth saying early
                    match out.get("id") {
                        None | Some(Value::Null) => {
                            out.remove("id");
                            Ok(out)
                        }
                        Some(Value::String(s)) if Uuid::parse_str(s).is_ok() => Ok(out),
                        Some(_) => Err(vec![bad("id", "expected a UUID")]),
                    }
                }
                _ => Err(vec![FieldError::new(
                    "",
                    "import.bad_row",
                    "each item must be a JSON object",
                )]),
            },
        })
        .collect();
    let columns = names
        .iter()
        .zip(&kinds)
        .filter(|(_, k)| matches!(k, Kind::Keep))
        .map(|(n, _)| n.clone())
        .collect();
    let ignored_columns = names
        .iter()
        .zip(&kinds)
        .filter(|(_, k)| matches!(k, Kind::Ignore))
        .map(|(n, _)| n.clone())
        .collect();
    Ok(Parsed {
        columns,
        ignored_columns,
        rows,
    })
}

/// Read an import file for `model`.
pub fn parse(model: &ModelDef, format: Format, data: &str) -> Result<Parsed> {
    if data.len() > MAX_IMPORT_BYTES {
        return Err(file_error(
            "/data",
            "import.too_large",
            format!(
                "the import data is larger than {} MiB",
                MAX_IMPORT_BYTES / 1024 / 1024
            ),
        ));
    }
    match format {
        Format::Csv => parse_csv(model, data),
        Format::Json => parse_json(model, data),
    }
}
