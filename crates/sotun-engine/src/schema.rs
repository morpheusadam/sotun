//! JSON Schemas of the generated capabilities (what MCP tools and OpenAPI render).

use serde_json::{Map, Value, json};
use sotun_model::{FieldDef, FieldType, ModelDef};

const UUID_PATTERN: &str = "^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$";

/// Schema of one writable field value.
pub fn field_schema(f: &FieldDef) -> Value {
    let mut s = Map::new();
    let mut set = |k: &str, v: Value| {
        s.insert(k.into(), v);
    };
    match f.ty {
        FieldType::String | FieldType::Text | FieldType::Email | FieldType::Phone | FieldType::Url => {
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
            set("description", json!("decimal number as a string, never a float"));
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
        FieldType::Ref | FieldType::File => {
            set("type", json!("string"));
            set("pattern", json!(UUID_PATTERN));
        }
        FieldType::Many2many => {
            set("type", json!("array"));
            set("items", json!({ "type": "string", "pattern": UUID_PATTERN }));
            set("maxItems", json!(1000));
            set("description", json!("ids of the linked records; replaces the whole set"));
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
        && !matches!(f.ty, FieldType::Many2many | FieldType::Bool | FieldType::Json)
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
        .filter(|(_, f)| f.required && f.default.is_none() && f.compute.is_none() && !f.readonly && f.ty != FieldType::One2many)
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
    props.insert("created_at".into(), json!({ "type": "string", "format": "date-time" }));
    props.insert("created_by".into(), json!({ "type": ["string", "null"], "pattern": UUID_PATTERN }));
    props.insert("updated_at".into(), json!({ "type": "string", "format": "date-time" }));
    props.insert("updated_by".into(), json!({ "type": ["string", "null"], "pattern": UUID_PATTERN }));
    props.insert("archived_at".into(), json!({ "type": ["string", "null"], "format": "date-time" }));
    props.insert("version".into(), json!({ "type": "integer", "minimum": 1 }));
    for (k, f) in &model.fields {
        let s = match f.ty {
            FieldType::One2many => json!({ "type": "array", "items": uuid_schema(), "description": "ids of the child records" }),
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
