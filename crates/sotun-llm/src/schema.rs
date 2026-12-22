//! JSON Schema check and the number-match guard.

use std::collections::BTreeSet;

use jsonschema::Validator;
use serde_json::Value;

pub fn compile(schema: &Value) -> Result<Validator, String> {
    jsonschema::validator_for(schema).map_err(|e| e.to_string())
}

/// All schema violations as short strings (path + message).
pub fn errors(v: &Validator, value: &Value) -> Vec<String> {
    v.iter_errors(value)
        .map(|e| format!("{}: {}", e.instance_path, e))
        .collect()
}

fn ascii_digit(c: char) -> char {
    match c {
        '\u{06F0}'..='\u{06F9}' => (b'0' + (c as u32 - 0x06F0) as u8) as char,
        '\u{0660}'..='\u{0669}' => (b'0' + (c as u32 - 0x0660) as u8) as char,
        '\u{066B}' => '.',
        _ => c,
    }
}

fn canon(tok: &str) -> Option<String> {
    let n: f64 = tok.trim_end_matches('.').parse().ok()?;
    Some(format!("{:.6}", n))
}

/// Every numeric token of a text (Persian/Arabic digits folded to ASCII).
fn text_numbers(s: &str, out: &mut BTreeSet<String>) {
    let mut cur = String::new();
    for c in s.chars().map(ascii_digit).chain(std::iter::once(' ')) {
        if c.is_ascii_digit() || (c == '.' && !cur.is_empty() && !cur.contains('.')) {
            cur.push(c);
        } else if !cur.is_empty() {
            if let Some(k) = canon(&cur) {
                out.insert(k);
            }
            cur.clear();
        }
    }
}

fn walk(v: &Value, skip: &[String], key: Option<&str>, out: &mut BTreeSet<String>) {
    match v {
        Value::Number(n) => {
            if key.is_none_or(|k| !skip.iter().any(|s| s == k))
                && let Some(k) = n.as_f64().and_then(|f| canon(&f.to_string()))
            {
                out.insert(k);
            }
        }
        Value::String(s) => {
            if key.is_none_or(|k| !skip.iter().any(|x| x == k)) {
                text_numbers(s, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| walk(x, skip, key, out)),
        Value::Object(m) => m.iter().for_each(|(k, x)| walk(x, skip, Some(k), out)),
        _ => {}
    }
}

/// Numbers in `output` that do not occur in `input`. Empty = the guard passes.
pub fn foreign_numbers(input: &Value, output: &Value, skip: &[String]) -> Vec<String> {
    let mut known = BTreeSet::new();
    walk(input, &[], None, &mut known);
    let mut used = BTreeSet::new();
    walk(output, skip, None, &mut used);
    used.difference(&known)
        .map(|k| k.trim_end_matches('0').trim_end_matches('.').to_string())
        .collect()
}
