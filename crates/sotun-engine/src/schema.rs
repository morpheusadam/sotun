//! JSON Schemas of the generated capabilities (what MCP tools and OpenAPI render).

use serde_json::{Map, Value, json};
use sotun_model::{FieldDef, FieldType, ModelDef, TransitionDef};

const UUID_PATTERN: &str =
    "^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$";

/// Schema of one writable field value.
pub fn field_schema(f: &FieldDef) -> Value {
    let mut s = Map::new();
    let mut set = |k: &str, v: Value| {
        s.insert(k.into(), v);
    };
    match f.ty {
        FieldType::String
        | FieldType::Text
        | FieldType::Email
        | FieldType::Phone
        | FieldType::Url => {
            set("type", json!("string"));
            if let Some(m) = f.max {
                set("maxLength", json!(m));
            }
            if matches!(f.ty, FieldType::String)
                && let Some(m) = f.min
            {
                set("minLength", json!(m));
            }
            match f.ty {
                FieldType::Email => set("format", json!("email")),
                FieldType::Url => set("format", json!("uri")),
                _ => {}
            }
        }
        FieldType::Int => {
            set("type", json!("integer"));
            if let Some(m) = f.min {
                set("minimum", json!(m));
            }
            if let Some(m) = f.max {
                set("maximum", json!(m));
            }
        }
        FieldType::Decimal | FieldType::Money => {
            set("type", json!("string"));
            set("pattern", json!("^-?[0-9]+(\\.[0-9]+)?$"));
            set(
                "description",
                json!("decimal number as a string, never a float"),
            );
        }
        FieldType::Bool => set("type", json!("boolean")),
        FieldType::Date => {
            set("type", json!("string"));
            set("format", json!("date"));
        }
        FieldType::Datetime => {
            set("type", json!("string"));
            set("format", json!("date-time"));
        }
        FieldType::Enum => {
            set("type", json!("string"));
            set("enum", json!(f.values));
        }
        FieldType::Ref => {
            set("type", json!("string"));
            set("pattern", json!(UUID_PATTERN));
        }
        FieldType::File => {
            // what the upload returned; only `id` is read, the server fills in the rest
            set("type", json!("object"));
            set("required", json!(["id"]));
            set(
                "properties",
                json!({ "id": { "type": "string", "pattern": UUID_PATTERN } }),
            );
        }
        FieldType::Many2many => {
            set("type", json!("array"));
            set(
                "items",
                json!({ "type": "string", "pattern": UUID_PATTERN }),
            );
            set("maxItems", json!(1000));
            set(
                "description",
                json!("ids of the linked records; replaces the whole set"),
            );
        }
        FieldType::One2many => {}
        FieldType::Json => {}
    }
    if let Some(l) = &f.label {
        let l = l.get("en");
        if !l.is_empty() && !s.contains_key("description") {
            s.insert("title".into(), json!(l));
        }
    }
    if !f.required
        && !matches!(
            f.ty,
            FieldType::Many2many | FieldType::Bool | FieldType::Json
        )
        && let Some(Value::String(t)) = s.get("type").cloned()
    {
        s.insert("type".into(), json!([t, "null"]));
    }
    Value::Object(s)
}

/// Properties of the fields a client may write.
pub fn writable(model: &ModelDef) -> Map<String, Value> {
    model
        .fields
        .iter()
        .filter(|(_, f)| f.compute.is_none() && !f.readonly && f.ty != FieldType::One2many)
        .map(|(k, f)| (k.clone(), field_schema(f)))
        .collect()
}

fn uuid_schema() -> Value {
    json!({ "type": "string", "pattern": UUID_PATTERN })
}

pub fn list_input(model: &ModelDef) -> Value {
    let names: Vec<&String> = model.fields.keys().collect();
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "filter": { "type": "object", "description": "filter tree: {field, op, value} or {and|or: [...]} or {not: ...}; ops: eq ne lt lte gt gte in nin like ilike is_null" },
            "sort": { "type": "array", "items": { "type": "string" }, "description": "field names, `-` prefix = descending" },
            "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50 },
            "cursor": { "type": "string", "description": "next_cursor of the previous page" },
            "q": { "type": "string", "maxLength": 200, "description": "full-text search over the model's fulltext fields (web-search syntax: words are ANDed, \"phrase\", or, -exclude); ANDed with filter" },
            "include_archived": { "type": "boolean", "default": false },
            "fields": { "type": "array", "items": { "type": "string", "enum": names }, "description": "output fields; many2many ids are only returned when named" },
        },
    })
}

pub fn get_input(model: &ModelDef) -> Value {
    json!({
        "type": "object",
        "required": ["id"],
        "additionalProperties": false,
        "properties": {
            "id": uuid_schema(),
            "fields": { "type": "array", "items": { "type": "string", "enum": model.fields.keys().collect::<Vec<_>>() } },
        },
    })
}

pub fn create_input(model: &ModelDef) -> Value {
    let required: Vec<&String> = model
        .fields
        .iter()
        .filter(|(_, f)| {
            f.required
                && f.default.is_none()
                && f.compute.is_none()
                && !f.readonly
                && f.ty != FieldType::One2many
        })
        .map(|(k, _)| k)
        .collect();
    json!({
        "type": "object",
        "required": ["fields"],
        "additionalProperties": false,
        "properties": { "fields": { "type": "object", "additionalProperties": false, "required": required, "properties": writable(model) } },
    })
}

pub fn update_input(model: &ModelDef) -> Value {
    json!({
        "type": "object",
        "required": ["id", "version", "fields"],
        "additionalProperties": false,
        "properties": {
            "id": uuid_schema(),
            "version": { "type": "integer", "minimum": 1, "description": "the `version` you read; a newer one fails with 412" },
            "fields": { "type": "object", "additionalProperties": false, "minProperties": 1, "properties": writable(model) },
        },
    })
}

pub fn delete_input() -> Value {
    json!({
        "type": "object",
        "required": ["id", "version"],
        "additionalProperties": false,
        "properties": { "id": uuid_schema(), "version": { "type": "integer", "minimum": 1 } },
    })
}

pub fn restore_input() -> Value {
    json!({ "type": "object", "required": ["id"], "additionalProperties": false, "properties": { "id": uuid_schema() } })
}

/// Schema of one record as the store returns it: system columns plus the model's fields. Nothing is
/// `required`, because field masks may hide any of them for a given caller.
pub fn record_schema(model: &ModelDef) -> Value {
    let mut props = Map::new();
    props.insert("id".into(), uuid_schema());
    props.insert("tenant_id".into(), uuid_schema());
    props.insert(
        "created_at".into(),
        json!({ "type": "string", "format": "date-time" }),
    );
    props.insert(
        "created_by".into(),
        json!({ "type": ["string", "null"], "pattern": UUID_PATTERN }),
    );
    props.insert(
        "updated_at".into(),
        json!({ "type": "string", "format": "date-time" }),
    );
    props.insert(
        "updated_by".into(),
        json!({ "type": ["string", "null"], "pattern": UUID_PATTERN }),
    );
    props.insert(
        "archived_at".into(),
        json!({ "type": ["string", "null"], "format": "date-time" }),
    );
    props.insert("version".into(), json!({ "type": "integer", "minimum": 1 }));
    for (k, f) in &model.fields {
        let s = match f.ty {
            FieldType::One2many => {
                json!({ "type": "array", "items": uuid_schema(), "description": "ids of the child records" })
            }
            _ => field_schema(f),
        };
        props.insert(k.clone(), s);
    }
    json!({ "type": "object", "properties": props })
}

pub fn list_output(model: &ModelDef) -> Value {
    json!({
        "type": "object",
        "required": ["items"],
        "properties": {
            "items": { "type": "array", "items": record_schema(model) },
            "next_cursor": { "type": ["string", "null"], "description": "pass as `cursor` for the next page; null on the last page" },
        },
    })
}

// ------------------------------------------------------------------------------ behaviour (M4)

pub fn transition_input(model: &ModelDef, t: &TransitionDef) -> Value {
    let mut props = Map::new();
    props.insert("id".into(), uuid_schema());
    props.insert("version".into(), json!({ "type": "integer", "minimum": 1, "description": "the `version` you read; optional, default: the current one" }));
    if !t.accept.is_empty() {
        let all = writable(model);
        let accepted: Map<String, Value> = all
            .into_iter()
            .filter(|(k, _)| t.accept.contains(k))
            .collect();
        props.insert("fields".into(), json!({ "type": "object", "additionalProperties": false, "properties": accepted, "description": "values to set together with the transition" }));
    }
    json!({ "type": "object", "required": ["id"], "additionalProperties": false, "properties": props })
}

pub fn report_input() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "filter": { "type": "object", "description": "extra filter, combined (AND) with the report's own; same language as `list`" },
            "limit": { "type": "integer", "minimum": 1, "maximum": 10000, "description": "maximum rows; default: the report's own limit or 1000" },
            "include_archived": { "type": "boolean", "default": false },
        },
    })
}

pub fn report_output() -> Value {
    json!({
        "type": "object",
        "required": ["rows"],
        "properties": {
            "rows": { "type": "array", "items": { "type": "object" }, "description": "one object per group: group columns, then measures. decimal and money results are strings" },
            "totals": { "type": "object", "description": "one row over the whole filtered set (only when the report asks for totals)" },
        },
    })
}

pub fn export_input(model: &ModelDef) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "format": { "type": "string", "enum": ["csv", "json"], "default": "csv" },
            "filter": { "type": "object", "description": "same language as `list`" },
            "sort": { "type": "array", "items": { "type": "string" } },
            "q": { "type": "string", "maxLength": 200, "description": "full-text search, same as `list`" },
            "include_archived": { "type": "boolean", "default": false },
            "limit": { "type": "integer", "minimum": 1, "maximum": MAX_EXPORT_ROWS, "description": "maximum rows" },
            "fields": { "type": "array", "items": { "type": "string", "enum": model.fields.keys().collect::<Vec<_>>() }, "description": "columns to export; default: every readable field" },
        },
    })
}

pub const MAX_EXPORT_ROWS: usize = 20_000;

pub fn export_output() -> Value {
    json!({
        "type": "object",
        "required": ["format", "count", "truncated", "columns"],
        "properties": {
            "format": { "type": "string" },
            "count": { "type": "integer" },
            "truncated": { "type": "boolean", "description": "true when more rows matched than the export limit" },
            "columns": { "type": "array", "items": { "type": "string" } },
            "data": { "type": "string", "description": "the CSV text (format csv)" },
            "rows": { "type": "array", "items": { "type": "object" }, "description": "the records (format json)" },
        },
    })
}

pub fn import_input(model: &ModelDef) -> Value {
    let keys: Vec<&String> = model
        .fields
        .iter()
        .filter(|(_, f)| f.unique && f.compute.is_none())
        .map(|(k, _)| k)
        .collect();
    json!({
        "type": "object",
        "required": ["format", "data"],
        "additionalProperties": false,
        "properties": {
            "format": { "type": "string", "enum": ["csv", "json"] },
            "data": { "type": ["string", "array", "object"], "description": "csv: the file text with a header row. json: an array of objects (or { items: [...] }), as a value or as text" },
            "mode": { "type": "string", "enum": ["create", "upsert"], "default": "create", "description": "upsert updates the record whose `key` matches and creates the rest" },
            "key": { "type": "string", "default": "id", "description": format!("upsert match column: `id` or a unique field ({})", keys.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(", ")) },
            "dry_run": { "type": "boolean", "default": false, "description": "validate every row, write nothing" },
            "on_error": { "type": "string", "enum": ["skip", "stop"], "default": "skip", "description": "skip: keep going and report failed rows; stop: end at the first failed row" },
        },
    })
}

pub fn import_output() -> Value {
    json!({
        "type": "object",
        "required": ["dry_run", "total", "created", "updated", "failed", "errors"],
        "properties": {
            "dry_run": { "type": "boolean" },
            "total": { "type": "integer", "description": "rows read from the file" },
            "created": { "type": "integer" },
            "updated": { "type": "integer" },
            "failed": { "type": "integer" },
            "skipped": { "type": "integer", "description": "rows not tried because on_error is `stop`" },
            "ignored_columns": { "type": "array", "items": { "type": "string" } },
            "errors": { "type": "array", "items": { "type": "object", "properties": { "row": { "type": "integer" }, "code": { "type": "string" }, "message": { "type": "string" }, "errors": { "type": "array", "items": { "type": "object" } } } } },
            "errors_truncated": { "type": "boolean", "description": "only the first errors are listed" },
        },
    })
}
