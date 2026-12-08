//! Turning JSON input into typed SQL parameters, with precise per-field validation errors.
//! Money and decimals travel as strings and are cast to `numeric` by the database: never floats.

use std::cmp::Ordering;

use serde_json::Value;
use sotun_model::util::{decimal_shape, is_date, is_datetime, suggest};
use sotun_model::{FieldDef, FieldType, ModelDef};
use sotun_types::FieldError;
use uuid::Uuid;

use crate::sql::Typed;

/// Text of a JSON number sent for a decimal or money field. Integers are exact. A fraction is a
/// binary float after parsing (serde_json has no arbitrary precision), so it is trusted only up to
/// 15 significant digits, where the shortest round-trip text is the text the client wrote
/// (`0.1` is `0.1`); more digits, or an exponent, must come as a string.
fn number_text(n: &serde_json::Number) -> Option<String> {
    let s = n.to_string();
    if n.is_i64() || n.is_u64() {
        return Some(s);
    }
    if s.contains(['e', 'E']) {
        return None;
    }
    let sig = s
        .chars()
        .filter(char::is_ascii_digit)
        .skip_while(|c| *c == '0')
        .count();
    (sig <= 15).then_some(s)
}

pub const MAX_JSON_BYTES: usize = 1_000_000;
pub const MAX_STRING: usize = 10_000;
pub const MAX_TEXT: usize = 1_000_000;
pub const MAX_M2M: usize = 1000;

/// SQL cast that goes with a field type (the parameter is always cast explicitly).
pub fn cast_of(ty: FieldType) -> &'static str {
    match ty {
        FieldType::String
        | FieldType::Text
        | FieldType::Email
        | FieldType::Phone
        | FieldType::Url
        | FieldType::Enum => "text",
        FieldType::Int => "bigint",
        FieldType::Decimal | FieldType::Money => "numeric",
        FieldType::Bool => "boolean",
        FieldType::Date => "date",
        FieldType::Datetime => "timestamptz",
        FieldType::Ref => "uuid",
        FieldType::Json | FieldType::File => "jsonb",
        FieldType::One2many | FieldType::Many2many => "text",
    }
}

fn fe(path: &str, code: &str, msg: impl Into<String>) -> FieldError {
    FieldError::new(path, code, msg)
}

fn type_hint(ty: FieldType) -> &'static str {
    match ty {
        FieldType::String | FieldType::Text => "send a JSON string",
        FieldType::Email => "send an email address like name@example.com",
        FieldType::Phone => "send a phone number such as +441234567890",
        FieldType::Url => "send a full http:// or https:// address",
        FieldType::Int => "send a whole JSON number",
        FieldType::Decimal | FieldType::Money => "send a decimal string such as \"12.50\"",
        FieldType::Bool => "send true or false",
        FieldType::Date => "send a date as YYYY-MM-DD",
        FieldType::Datetime => "send an RFC 3339 time with a zone, e.g. 2026-12-08T10:30:00Z",
        FieldType::Enum => "send one of the allowed values",
        FieldType::Ref => "send the id (uuid) of the target record",
        FieldType::Json => "send any JSON value",
        FieldType::File => "send the JSON object returned by the file upload",
        FieldType::One2many | FieldType::Many2many => "send a list of ids",
    }
}

/// Compare a plain decimal string with a whole number, exactly (no float involved).
pub fn dec_cmp_int(s: &str, n: i64) -> Ordering {
    let neg = s.starts_with('-');
    let body = s.trim_start_matches(['-', '+']);
    let (int, frac) = body.split_once('.').unwrap_or((body, ""));
    let int = int.trim_start_matches('0');
    let frac_nonzero = frac.bytes().any(|b| b != b'0');
    let sign_s: i64 = if int.is_empty() && !frac_nonzero {
        0
    } else if neg {
        -1
    } else {
        1
    };
    let sign_n = n.signum();
    if sign_s != sign_n || sign_s == 0 {
        return sign_s.cmp(&sign_n);
    }
    let nm = n.unsigned_abs().to_string();
    let mag = match int.len().cmp(&nm.len()).then_with(|| int.cmp(nm.as_str())) {
        Ordering::Equal if frac_nonzero => Ordering::Greater,
        o => o,
    };
    if neg { mag.reverse() } else { mag }
}

/// Validate one value for a stored field; returns the SQL parameter or pushes errors.
pub fn field_value(
    name: &str,
    f: &FieldDef,
    v: &Value,
    errs: &mut Vec<FieldError>,
) -> Option<Typed> {
    let path = format!("/fields/{name}");
    let cast = cast_of(f.ty);
    if v.is_null() {
        if f.required {
            errs.push(
                fe(
                    &path,
                    "validation.required",
                    format!("`{name}` is required and cannot be null"),
                )
                .hint("send a value"),
            );
            return None;
        }
        return Some(Typed::null(cast));
    }
    let bad = |errs: &mut Vec<FieldError>, msg: String| {
        errs.push(fe(&path, "validation.invalid", msg).hint(type_hint(f.ty)));
        None
    };
    match f.ty {
        FieldType::String
        | FieldType::Text
        | FieldType::Email
        | FieldType::Phone
        | FieldType::Url => {
            let Some(s) = v.as_str() else {
                return bad(errs, format!("`{name}` must be a string"));
            };
            if s.contains('\0') {
                return bad(errs, "text cannot contain NUL characters".into());
            }
            let len = s.chars().count() as i64;
            let cap = f.max.unwrap_or(match f.ty {
                FieldType::Text => MAX_TEXT as i64,
                FieldType::Email => 254,
                FieldType::Url => 2048,
                FieldType::Phone => 32,
                _ => MAX_STRING as i64,
            });
            if len > cap {
                errs.push(fe(
                    &path,
                    "validation.too_long",
                    format!("`{name}` has {len} characters, the maximum is {cap}"),
                ));
                return None;
            }
            if let Some(mn) = f.min
                && matches!(f.ty, FieldType::String | FieldType::Text)
                && len < mn
            {
                errs.push(fe(
                    &path,
                    "validation.too_short",
                    format!("`{name}` has {len} characters, the minimum is {mn}"),
                ));
                return None;
            }
            let ok = match f.ty {
                FieldType::Email => is_email(s),
                FieldType::Phone => is_phone(s),
                FieldType::Url => is_url(s),
                _ => true,
            };
            if !ok {
                return bad(errs, format!("`{name}` is not a valid {}", f.ty.as_str()));
            }
            Some(Typed::text(s, cast))
        }
        FieldType::Enum => {
            let Some(s) = v.as_str() else {
                return bad(errs, format!("`{name}` must be a string"));
            };
            if !f.values.iter().any(|x| x == s) {
                let hint = match suggest(s, f.values.iter().map(String::as_str)) {
                    Some(d) => format!("did you mean `{d}`?"),
                    None => format!("allowed values: {}", f.values.join(", ")),
                };
                errs.push(
                    fe(
                        &path,
                        "validation.enum",
                        format!("`{s}` is not an allowed value of `{name}`"),
                    )
                    .hint(hint),
                );
                return None;
            }
            Some(Typed::text(s, cast))
        }
        FieldType::Int => {
            let Some(n) = v.as_i64() else {
                return bad(errs, format!("`{name}` must be a whole number"));
            };
            if let Some(mx) = f.max
                && n > mx
            {
                errs.push(fe(
                    &path,
                    "validation.too_large",
                    format!("`{name}` is {n}, the maximum is {mx}"),
                ));
                return None;
            }
            if let Some(mn) = f.min
                && n < mn
            {
                errs.push(fe(
                    &path,
                    "validation.too_small",
                    format!("`{name}` is {n}, the minimum is {mn}"),
                ));
                return None;
            }
            Some(Typed::int(n))
        }
        FieldType::Decimal | FieldType::Money => {
            let text = match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => match number_text(n) {
                    Some(t) => t,
                    None => {
                        return bad(
                            errs,
                            format!("`{name}` must be a decimal string such as \"12.30\""),
                        );
                    }
                },
                _ => return bad(errs, format!("`{name}` must be a decimal string or number")),
            };
            let Some((int_digits, frac_digits)) = decimal_shape(&text) else {
                return bad(errs, format!("`{text}` is not a plain decimal number"));
            };
            let scale = f.effective_scale() as usize;
            let prec: usize = if f.ty == FieldType::Money { 20 } else { 28 };
            if frac_digits > scale {
                errs.push(
                    fe(
                        &path,
                        "validation.scale",
                        format!("`{name}` allows {scale} decimal places, got {frac_digits}"),
                    )
                    .hint("round the amount before sending it"),
                );
                return None;
            }
            if int_digits > prec - scale {
                errs.push(fe(
                    &path,
                    "validation.too_large",
                    format!(
                        "`{name}` is too large (at most {} whole digits)",
                        prec - scale
                    ),
                ));
                return None;
            }
            if let Some(mx) = f.max
                && dec_cmp_int(&text, mx) == Ordering::Greater
            {
                errs.push(fe(
                    &path,
                    "validation.too_large",
                    format!("`{name}` is {text}, the maximum is {mx}"),
                ));
                return None;
            }
            if let Some(mn) = f.min
                && dec_cmp_int(&text, mn) == Ordering::Less
            {
                errs.push(fe(
                    &path,
                    "validation.too_small",
                    format!("`{name}` is {text}, the minimum is {mn}"),
                ));
                return None;
            }
            Some(Typed::text(text.trim_start_matches('+'), cast))
        }
        FieldType::Bool => match v.as_bool() {
            Some(b) => Some(Typed::boolean(b)),
            None => bad(errs, format!("`{name}` must be true or false")),
        },
        FieldType::Date => match v.as_str() {
            Some(s) if is_date(s) => Some(Typed::text(s, cast)),
            _ => bad(errs, format!("`{name}` must be a date YYYY-MM-DD")),
        },
        FieldType::Datetime => match v.as_str() {
            Some(s) if is_datetime(s) => Some(Typed::text(s, cast)),
            _ => bad(
                errs,
                format!("`{name}` must be an RFC 3339 timestamp with a zone"),
            ),
        },
        FieldType::Ref => match v.as_str().and_then(|s| Uuid::try_parse(s).ok()) {
            Some(u) => Some(Typed::text(&u.to_string(), cast)),
            None => bad(errs, format!("`{name}` must be the uuid of a record")),
        },
        FieldType::Json => {
            if serde_json::to_vec(v).map(|b| b.len()).unwrap_or(usize::MAX) > MAX_JSON_BYTES {
                errs.push(fe(
                    &path,
                    "validation.too_large",
                    format!("`{name}` is larger than {MAX_JSON_BYTES} bytes"),
                ));
                return None;
            }
            Some(Typed::json(v.clone()))
        }
        FieldType::File => {
            if !v.is_object() {
                return bad(errs, format!("`{name}` must be a file object"));
            }
            Some(Typed::json(v.clone()))
        }
        FieldType::One2many | FieldType::Many2many => {
            bad(errs, format!("`{name}` is a relation list, not a column"))
        }
    }
}

/// Lenient parse for a filter operand: query strings carry everything as text.
pub fn filter_value(ty: FieldType, f: Option<&FieldDef>, v: &Value) -> Result<Typed, String> {
    let cast = cast_of(ty);
    if v.is_null() {
        return Ok(Typed::null(cast));
    }
    match ty {
        FieldType::String
        | FieldType::Text
        | FieldType::Email
        | FieldType::Phone
        | FieldType::Url
        | FieldType::Enum => match v {
            Value::String(s) if !s.contains('\0') => Ok(Typed::text(s, cast)),
            _ => Err("expected a string".into()),
        },
        FieldType::Int => match v {
            Value::Number(n) => n
                .as_i64()
                .map(Typed::int)
                .ok_or_else(|| "expected a whole number".to_string()),
            Value::String(s) => s
                .trim()
                .parse::<i64>()
                .map(Typed::int)
                .map_err(|_| "expected a whole number".to_string()),
            _ => Err("expected a whole number".into()),
        },
        FieldType::Decimal | FieldType::Money => {
            let text = match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => number_text(n)
                    .ok_or_else(|| "send decimals as strings, e.g. \"12.30\"".to_string())?,
                _ => return Err("expected a decimal number".into()),
            };
            if decimal_shape(&text).is_none() {
                return Err(format!("`{text}` is not a plain decimal number"));
            }
            Ok(Typed::text(text.trim_start_matches('+'), cast))
        }
        FieldType::Bool => match v {
            Value::Bool(b) => Ok(Typed::boolean(*b)),
            Value::String(s) if s == "true" => Ok(Typed::boolean(true)),
            Value::String(s) if s == "false" => Ok(Typed::boolean(false)),
            _ => Err("expected true or false".into()),
        },
        FieldType::Date => match v.as_str() {
            Some(s) if is_date(s) => Ok(Typed::text(s, cast)),
            _ => Err("expected a date YYYY-MM-DD".into()),
        },
        FieldType::Datetime => match v.as_str() {
            Some(s) if is_datetime(s) => Ok(Typed::text(s, cast)),
            _ => Err("expected an RFC 3339 timestamp with a zone".into()),
        },
        FieldType::Ref => match v.as_str().and_then(|s| Uuid::try_parse(s).ok()) {
            Some(u) => Ok(Typed::text(&u.to_string(), cast)),
            None => Err("expected a uuid".into()),
        },
        FieldType::Json | FieldType::File => {
            let _ = f;
            Err("json and file fields cannot be filtered".into())
        }
        FieldType::One2many | FieldType::Many2many => {
            Err("relation lists cannot be filtered".into())
        }
    }
}

pub fn is_email(s: &str) -> bool {
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((local, domain)) = s.rsplit_once('@') else {
        return false;
    };
    !local.is_empty()
        && !local.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..")
        && !domain.contains('@')
}

pub fn is_phone(s: &str) -> bool {
    let digits = s.chars().filter(char::is_ascii_digit).count();
    (5..=20).contains(&digits)
        && s.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-' | '(' | ')' | '.'))
}

pub fn is_url(s: &str) -> bool {
    let rest = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"));
    match rest {
        Some(r) => {
            !r.is_empty()
                && !r.starts_with('/')
                && !s.chars().any(|c| c.is_whitespace() || c.is_control())
        }
        None => false,
    }
}

/// Parsed write set of one create/update call.
#[derive(Debug, Default)]
pub struct Prepared {
    /// `(column, parameter)` pairs for the model table.
    pub cols: Vec<(String, Typed)>,
    /// Many-to-many fields to replace: `(field, ids)`.
    pub m2m: Vec<(String, Vec<Uuid>)>,
    /// Names of every field written (audit trail lists names, never values).
    pub names: Vec<String>,
}

/// Validate a whole input object against the model. All problems are reported together.
///
/// `engine` names fields the engine writes itself (readonly or stored-computed fields): they skip
/// the readonly and write-mask checks. Virtual computed fields and one2many lists are never writable.
pub fn prepare(
    model: &ModelDef,
    input: &serde_json::Map<String, Value>,
    creating: bool,
    write: Option<&[String]>,
    engine: &[String],
) -> Result<Prepared, sotun_types::Error> {
    use sotun_model::RESERVED;
    use sotun_types::Error;
    let mut errs: Vec<FieldError> = vec![];
    let mut denied: Vec<FieldError> = vec![];
    let mut out = Prepared::default();
    for (k, v) in input {
        let path = format!("/fields/{k}");
        if RESERVED.contains(&k.as_str()) {
            errs.push(
                fe(
                    &path,
                    "validation.system_field",
                    format!("`{k}` is set by the system and cannot be written"),
                )
                .hint("remove it from the input"),
            );
            continue;
        }
        let Some(f) = model.fields.get(k) else {
            let hint = match suggest(k, model.fields.keys().map(String::as_str)) {
                Some(d) => format!("did you mean `{d}`?"),
                None => "check the field names of the model".to_string(),
            };
            errs.push(
                fe(
                    &path,
                    "validation.unknown_field",
                    format!("the model has no field `{k}`"),
                )
                .hint(hint),
            );
            continue;
        };
        let by_engine = engine.iter().any(|x| x == k);
        if f.is_virtual_computed()
            || f.ty == FieldType::One2many
            || (!by_engine && (f.compute.is_some() || f.readonly))
        {
            errs.push(
                fe(
                    &path,
                    "validation.readonly",
                    format!("`{k}` cannot be written through the API"),
                )
                .hint(if f.ty == FieldType::One2many {
                    "change the records that point here instead"
                } else {
                    "it is computed or read-only"
                }),
            );
            continue;
        }
        if let Some(w) = write
            && !by_engine
            && !w.iter().any(|x| x == k)
        {
            denied.push(fe(
                &path,
                "forbidden.field",
                format!("you may not write `{k}`"),
            ));
            continue;
        }
        if f.ty == FieldType::Many2many {
            match m2m_ids(k, v, f.required) {
                Ok(ids) => {
                    out.names.push(k.clone());
                    out.m2m.push((k.clone(), ids));
                }
                Err(e) => errs.push(e),
            }
            continue;
        }
        if let Some(t) = field_value(k, f, v, &mut errs) {
            out.names.push(k.clone());
            out.cols.push((k.clone(), t));
        }
    }
    if creating {
        for (k, f) in &model.fields {
            if !f.required
                || f.default.is_some()
                || f.readonly
                || f.compute.is_some()
                || f.ty == FieldType::One2many
                || input.contains_key(k)
            {
                continue;
            }
            errs.push(
                fe(
                    &format!("/fields/{k}"),
                    "validation.required",
                    format!("`{k}` is required"),
                )
                .hint("add it to the input"),
            );
        }
    }
    if !denied.is_empty() {
        return Err(Error::forbidden("forbidden.field").with_errors(denied));
    }
    if !errs.is_empty() {
        return Err(Error::validation(errs));
    }
    Ok(out)
}

fn m2m_ids(name: &str, v: &Value, required: bool) -> Result<Vec<Uuid>, FieldError> {
    let path = format!("/fields/{name}");
    let Some(arr) = v.as_array() else {
        return Err(fe(
            &path,
            "validation.invalid",
            format!("`{name}` must be a list of ids"),
        )
        .hint(type_hint(FieldType::Many2many)));
    };
    if arr.len() > MAX_M2M {
        return Err(fe(
            &path,
            "validation.too_large",
            format!("`{name}` takes at most {MAX_M2M} ids"),
        ));
    }
    let mut ids: Vec<Uuid> = Vec::with_capacity(arr.len());
    for (i, x) in arr.iter().enumerate() {
        match x.as_str().and_then(|s| Uuid::try_parse(s).ok()) {
            Some(u) => {
                if !ids.contains(&u) {
                    ids.push(u);
                }
            }
            None => {
                return Err(fe(
                    &format!("{path}/{i}"),
                    "validation.invalid",
                    "each entry must be the uuid of a record",
                ));
            }
        }
    }
    if required && ids.is_empty() {
        return Err(fe(
            &path,
            "validation.required",
            format!("`{name}` needs at least one entry"),
        ));
    }
    Ok(ids)
}
