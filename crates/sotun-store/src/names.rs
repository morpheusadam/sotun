//! Names of schemas, tables and managed database objects. Every identifier that reaches SQL text
//! comes from here or from a validated definition, and is always double-quoted.

use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Quote an identifier. Definition keys are already `[a-z][a-z0-9_]*`; the doubling of `"` is a
/// second line of defence, never the first.
pub fn q(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

/// `t_<uuid without dashes>`: the schema that holds one tenant's model tables.
pub fn schema_name(tenant: Uuid) -> String {
    format!("t_{}", tenant.simple())
}

/// Tenant id back from a schema name made by [`schema_name`].
pub fn tenant_of_schema(schema: &str) -> Option<Uuid> {
    let rest = schema.strip_prefix("t_")?;
    if rest.len() != 32 {
        return None;
    }
    Uuid::try_parse(rest).ok()
}

/// `"schema"."table"`.
pub fn qt(schema: &str, table: &str) -> String {
    format!("{}.{}", q(schema), q(table))
}

/// First 8 hex digits of the SHA-256 of `s`.
pub fn hash8(s: &str) -> String {
    let d = Sha256::digest(s.as_bytes());
    d[..4].iter().map(|b| format!("{b:02x}")).collect()
}

/// Full lowercase hex SHA-256 of `s`.
pub fn sha_hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn clip(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// True when `name` was made by [`obj_name`] for this kind, table and label (whatever the
/// definition hash). Lets a database error name the YAML constraint or unique key it came from.
pub fn obj_name_is(name: &str, kind: &str, table: &str, label: &str) -> bool {
    let room = 63 - (3 + kind.len() + 1 + 1 + 8);
    let prefix = format!("sx_{kind}_{}_", clip(&format!("{table}_{label}"), room));
    name.strip_prefix(&prefix)
        .is_some_and(|h| h.len() == 8 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}
/// Many-to-many join table of `field` on `<app>.<model>`.
pub fn join_table(app: &str, model: &str, field: &str) -> String {
    let full = format!("{app}_{model}__{field}");
    if full.len() <= 63 {
        full
    } else {
        format!("{}_{}", clip(&full, 54), hash8(&full))
    }
}

/// Name of a managed constraint or index: `sx_<kind>_<readable>_<hash8>`, at most 63 bytes.
///
/// `kind` is `f` (foreign key), `c` (check), `u` (unique index) or `i` (index). The hash covers the
/// table and the logical definition (`def`), so a changed definition gets a new name and the
/// planner diffs managed objects purely by name.
pub fn obj_name(kind: &str, table: &str, label: &str, def: &str) -> String {
    let h = hash8(&format!("{kind}|{table}|{def}"));
    let readable = format!("{table}_{label}");
    let room = 63 - (3 + kind.len() + 1 + 1 + 8);
    format!("sx_{kind}_{}_{h}", clip(&readable, room))
}
