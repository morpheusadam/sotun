//! CSV / JSON export and import: the capabilities `<app>.<model>.export` and `<app>.<model>.import`.
//!
//! Export pages through `list` (so the caller's row scope and field masks apply) and renders the
//! rows with [`sotun_io`]. Import parses the whole file first (file-level problems fail the call
//! with 422), then writes row by row: each row is its own transaction through the same create and
//! update code as the standard capabilities, so validation, unique checks, stored computed fields
//! and per-record events behave exactly as for a single `create`/`update`. A bad row never aborts
//! the others (unless `on_error: stop`); every failure is reported with its row number.

use std::sync::Arc;

use serde_json::{Map, Value, json};
use sotun_io::{Format, MAX_IMPORT_BYTES};
use sotun_kernel::Ctx;
use sotun_model::{Filter, ModelDef, system_column_type};
use sotun_store::{ModelRef, Query, Record, StoreHandle, coerce};
use sotun_types::{Error, FieldError, Result};
use uuid::Uuid;

use crate::access::access_for;
use crate::common::emit_kind;
use crate::computed::Plan;
use crate::crud::{
    create_record, invalid, list_records, object, query_of, unknown_keys, update_record,
};
use crate::schema::MAX_EXPORT_ROWS;

/// Rows fetched per page while exporting.
const PAGE: usize = 200;
/// Row errors listed in an import result.
const MAX_ERRORS: usize = 500;

fn format_of(o: &Map<String, Value>, default: Option<&str>) -> Result<Format> {
    match o.get("format").filter(|f| !f.is_null()) {
        Some(Value::String(s)) => Format::parse(s),
        Some(_) => Err(invalid(
            "/format",
            "validation.type",
            "`format` is a string: csv or json",
        )),
        None => match default {
            Some(d) => Format::parse(d),
            None => Err(invalid(
                "/format",
                "validation.required",
                "`format` is required: csv or json",
            )),
        },
    }
}

fn flag(o: &Map<String, Value>, key: &str) -> Result<bool> {
    match o.get(key).filter(|b| !b.is_null()) {
        None => Ok(false),
        Some(b) => b.as_bool().ok_or_else(|| {
            invalid(
                &format!("/{key}"),
                "validation.type",
                "expected true or false",
            )
        }),
    }
}

// ---------------------------------------------------------------- export

pub async fn export(
    ctx: Ctx,
    m: ModelRef,
    model: Arc<ModelDef>,
    plan: Arc<Plan>,
    input: Value,
) -> Result<Value> {
    let store = ctx.resource::<StoreHandle>()?;
    let cap = format!("{}.{}.export", m.app, m.model);
    let a = access_for(&ctx, &cap, &model)?;
    let o = object(&input)?;
    unknown_keys(
        o,
        &[
            "format",
            "filter",
            "sort",
            "q",
            "include_archived",
            "limit",
            "fields",
        ],
    )?;
    let format = format_of(o, Some("csv"))?;
    let mut q: Query = query_of(o)?;
    let want = (q.limit.map(|l| l as usize).unwrap_or(MAX_EXPORT_ROWS)).min(MAX_EXPORT_ROWS);

    let columns: Vec<String> = match q.fields.take() {
        Some(list) => {
            let mut cols: Vec<String> = vec![];
            let mut errs = vec![];
            for f in list {
                let ok = system_column_type(&f).is_some()
                    || model
                        .fields
                        .get(&f)
                        .is_some_and(|d| d.ty != sotun_model::FieldType::One2many);
                if !ok {
                    let hint = match sotun_model::util::suggest(
                        &f,
                        model.fields.keys().map(String::as_str),
                    ) {
                        Some(d) => format!("did you mean `{d}`?"),
                        None => "name a field of the model".to_string(),
                    };
                    errs.push(
                        FieldError::new(
                            "/fields",
                            "validation.unknown_field",
                            format!("`{f}` cannot be exported"),
                        )
                        .hint(hint),
                    );
                } else if !cols.contains(&f) {
                    cols.push(f);
                }
            }
            if !errs.is_empty() {
                return Err(Error::validation(errs));
            }
            cols
        }
        None => sotun_io::export_columns(&model, a.read.as_deref()),
    };
    // system columns come back whatever is asked for; the rest is asked for by name
    let wanted: Vec<String> = columns
        .iter()
        .filter(|c| system_column_type(c).is_none())
        .cloned()
        .collect();
    q.fields = if wanted.is_empty() {
        None
    } else {
        Some(wanted)
    };

    let mut rows: Vec<Record> = vec![];
    let mut truncated = false;
    loop {
        q.limit = Some(PAGE.min(want - rows.len()) as u32);
        let page = list_records(&ctx, &store, &m, &model, &plan, q.clone(), &a).await?;
        rows.extend(page.items);
        match page.next_cursor {
            Some(c) if rows.len() < want => q.cursor = Some(c),
            Some(_) => {
                truncated = true;
                break;
            }
            None => break,
        }
    }
    let rows: Vec<Record> = rows
        .into_iter()
        .map(|r| {
            columns
                .iter()
                .filter_map(|c| r.get(c).map(|v| (c.clone(), v.clone())))
                .collect()
        })
        .collect();
    let count = rows.len();
    let mut out = json!({ "format": format.as_str(), "count": count, "truncated": truncated, "columns": columns });
    match format {
        Format::Csv => out["data"] = Value::String(sotun_io::write_csv(&columns, &rows)?),
        Format::Json => out["rows"] = Value::Array(rows.into_iter().map(Value::Object).collect()),
    }
    Ok(out)
}

// ---------------------------------------------------------------- import

/// One failed row as the result lists it.
fn row_error(row: usize, e: &Error) -> Value {
    json!({
        "row": row,
        "code": e.code,
        "message": e.detail.clone().unwrap_or_else(|| e.code.clone()),
        "errors": e.errors,
    })
}

fn row_failure(row: usize, code: &str, message: impl Into<String>) -> Value {
    json!({ "row": row, "code": code, "message": message.into(), "errors": [] })
}

enum Action {
    Create,
    Update { id: Uuid, version: i64 },
}

/// Find the record an upsert row refers to.
#[allow(clippy::too_many_arguments)]
async fn locate(
    ctx: &Ctx,
    store: &StoreHandle,
    m: &ModelRef,
    model: &ModelDef,
    plan: &Plan,
    a: &sotun_store::Access,
    key: &str,
    rec: &mut Record,
) -> std::result::Result<Action, Value> {
    let row = 0;
    let missing = || {
        row_failure(
            row,
            "import.missing_key",
            format!("the `{key}` column is empty on this row"),
        )
    };
    let value = rec
        .get(key)
        .cloned()
        .filter(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty()))
        .ok_or_else(missing)?;
    if key == "id" {
        rec.remove("id");
        let id = value
            .as_str()
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
            .ok_or_else(|| row_failure(row, "import.bad_value", "`id` must be a UUID"))?;
        return match store.get(&ctx.principal, m, id, a).await {
            Ok(found) => Ok(Action::Update {
                id,
                version: found.get("version").and_then(Value::as_i64).unwrap_or(1),
            }),
            Err(e) if e.status == 404 => Err(row_failure(
                row,
                "import.not_found",
                format!("no record with id {id}"),
            )),
            Err(e) => Err(row_error(row, &e)),
        };
    }
    let q = Query {
        filter: Some(Filter::eq(key, value)),
        limit: Some(2),
        fields: Some(vec![key.to_string()]),
        ..Query::default()
    };
    let page = list_records(ctx, store, m, model, plan, q, a)
        .await
        .map_err(|e| row_error(row, &e))?;
    match page.items.as_slice() {
        [] => Ok(Action::Create),
        [one] => match (
            one.get("id")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok()),
            one.get("version").and_then(Value::as_i64),
        ) {
            (Some(id), Some(version)) => Ok(Action::Update { id, version }),
            _ => Err(row_failure(
                row,
                "import.lookup_failed",
                "the matching record has no id",
            )),
        },
        _ => Err(row_failure(
            row,
            "import.ambiguous_key",
            format!("more than one record matches `{key}`"),
        )),
    }
}

fn with_row(mut v: Value, row: usize) -> Value {
    v["row"] = json!(row);
    v
}

pub async fn import(
    ctx: Ctx,
    m: ModelRef,
    model: Arc<ModelDef>,
    plan: Arc<Plan>,
    input: Value,
) -> Result<Value> {
    let store = ctx.resource::<StoreHandle>()?;
    let cap = format!("{}.{}.import", m.app, m.model);
    let a = access_for(&ctx, &cap, &model)?;
    let o = object(&input)?;
    unknown_keys(o, &["format", "data", "mode", "key", "dry_run", "on_error"])?;
    let format = format_of(o, None)?;
    let text = match o.get("data") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => {
            return Err(invalid(
                "/data",
                "validation.required",
                "`data` is required: the file text, or for json an array of records",
            ));
        }
        Some(other) => serde_json::to_string(other)
            .map_err(|e| invalid("/data", "validation.type", e.to_string()))?,
    };
    if text.len() > MAX_IMPORT_BYTES {
        return Err(invalid(
            "/data",
            "import.too_large",
            format!(
                "the file is larger than {} MiB",
                MAX_IMPORT_BYTES / 1024 / 1024
            ),
        ));
    }
    let upsert = match o.get("mode").and_then(Value::as_str) {
        None | Some("create") => false,
        Some("upsert") => true,
        Some(_) => {
            return Err(invalid(
                "/mode",
                "validation.enum",
                "`mode` is `create` or `upsert`",
            ));
        }
    };
    let key = o
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or("id")
        .to_string();
    if upsert
        && key != "id"
        && !model
            .fields
            .get(&key)
            .is_some_and(|f| f.unique && f.compute.is_none())
    {
        let keys: Vec<&str> = model
            .fields
            .iter()
            .filter(|(_, f)| f.unique && f.compute.is_none())
            .map(|(k, _)| k.as_str())
            .collect();
        let hint = if keys.is_empty() {
            "this model has no unique field; use `id`".to_string()
        } else {
            format!("unique fields: id, {}", keys.join(", "))
        };
        return Err(Error::validation(vec![
            FieldError::new(
                "/key",
                "import.bad_key",
                format!("`{key}` cannot identify records"),
            )
            .hint(hint),
        ]));
    }
    let dry_run = flag(o, "dry_run")?;
    let stop = match o.get("on_error").and_then(Value::as_str) {
        None | Some("skip") => false,
        Some("stop") => true,
        Some(_) => {
            return Err(invalid(
                "/on_error",
                "validation.enum",
                "`on_error` is `skip` or `stop`",
            ));
        }
    };

    let parsed = sotun_io::parse(&model, format, &text)?;
    if upsert && !parsed.columns.contains(&key) {
        return Err(Error::validation(vec![
            FieldError::new(
                "/data",
                "import.key_missing",
                format!("upsert needs a `{key}` column in the file"),
            )
            .hint("add the column or choose another `key`"),
        ]));
    }

    let total = parsed.rows.len();
    let (mut created, mut updated, mut failed, mut skipped) = (0usize, 0usize, 0usize, 0usize);
    let mut errors: Vec<Value> = vec![];
    fn note(errors: &mut Vec<Value>, v: Value) {
        if errors.len() < MAX_ERRORS {
            errors.push(v);
        }
    }
    let mut rows = parsed.rows.into_iter();
    while let Some(r) = rows.next() {
        let row = r.row;
        let mut rec = match r.fields {
            Ok(rec) => rec,
            Err(errs) => {
                failed += 1;
                let code = errs
                    .first()
                    .map(|e| e.code.clone())
                    .unwrap_or_else(|| "import.bad_value".into());
                note(
                    &mut errors,
                    json!({ "row": row, "code": code, "message": "the row has invalid values", "errors": errs }),
                );
                if stop {
                    skipped = rows.count();
                    break;
                }
                continue;
            }
        };
        let action = if upsert {
            match locate(&ctx, &store, &m, &model, &plan, &a, &key, &mut rec).await {
                Ok(act) => act,
                Err(e) => {
                    failed += 1;
                    note(&mut errors, with_row(e, row));
                    if stop {
                        skipped = rows.count();
                        break;
                    }
                    continue;
                }
            }
        } else {
            rec.remove("id");
            Action::Create
        };
        let outcome: Result<bool> = if dry_run {
            coerce::prepare(
                &model,
                &rec,
                matches!(action, Action::Create),
                a.write.as_deref(),
                &[],
            )
            .map(|_| matches!(action, Action::Create))
        } else {
            match action {
                Action::Create => create_record(&ctx, &store, &m, &model, &plan, &rec, &a)
                    .await
                    .map(|_| true),
                Action::Update { id, version } => {
                    update_record(&ctx, &store, &m, &model, &plan, id, version, &rec, &a)
                        .await
                        .map(|_| false)
                }
            }
        };
        match outcome {
            Ok(true) => created += 1,
            Ok(false) => updated += 1,
            Err(e) => {
                failed += 1;
                note(&mut errors, row_error(row, &e));
                if stop {
                    skipped = rows.count();
                    break;
                }
            }
        }
    }

    if !dry_run && created + updated > 0 {
        emit_kind(
            &ctx,
            format!("{}.{}.imported.v1", m.app, m.model),
            json!({ "app": m.app, "model": m.model, "total": total, "created": created, "updated": updated, "failed": failed }),
        );
    }
    let mut out = json!({
        "dry_run": dry_run,
        "total": total,
        "created": created,
        "updated": updated,
        "failed": failed,
        "ignored_columns": parsed.ignored_columns,
        "errors": errors,
    });
    if skipped > 0 {
        out["skipped"] = json!(skipped);
    }
    if failed > errors.len() {
        out["errors_truncated"] = json!(true);
    }
    Ok(out)
}
