//! SQL migrations (`CREATE TABLE`) and Prisma schemas.

use regex::Regex;

use super::{Analyzer, normalise_type};
use crate::map::{CapabilityMap, Entity, Field, Relation, RelationKind, Source, item_id};

pub struct Sql;

impl Analyzer for Sql {
    fn language(&self) -> &'static str {
        "sql"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &["sql", "prisma"]
    }
    fn analyze(&self, rel: &str, src: &str, out: &mut CapabilityMap) {
        if rel.ends_with(".prisma") {
            prisma(rel, src, out);
        } else {
            create_tables(rel, src, out);
        }
    }
}

fn at(rel: &str, src: &str, offset: usize) -> Source {
    let line = src.get(..offset).map_or(0, |s| s.matches('\n').count());
    Source {
        file: rel.to_string(),
        line: u32::try_from(line).unwrap_or(u32::MAX - 1) + 1,
    }
}

fn create_tables(rel: &str, src: &str, out: &mut CapabilityMap) {
    let head =
        Regex::new(r#"(?i)create\s+table\s+(?:if\s+not\s+exists\s+)?[`"\[]?([\w.]+)[`"\]]?\s*\("#)
            .expect("static regex");
    let refs = Regex::new(r#"(?i)references\s+[`"]?([\w.]+)[`"]?"#).expect("static regex");
    for m in head.captures_iter(src) {
        let whole = m.get(0).expect("match");
        let table = m[1].rsplit('.').next().unwrap_or(&m[1]).to_string();
        // body = up to the matching close paren
        let rest = &src[whole.end()..];
        let (mut depth, mut end) = (1usize, rest.len());
        for (i, ch) in rest.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = &rest[..end];
        let mut fields = Vec::new();
        for part in split_top(body) {
            let p = part.trim();
            let up = p.to_ascii_uppercase();
            if p.is_empty()
                || [
                    "PRIMARY KEY",
                    "FOREIGN KEY",
                    "UNIQUE",
                    "CONSTRAINT",
                    "KEY ",
                    "INDEX",
                    "CHECK",
                ]
                .iter()
                .any(|k| up.starts_with(k))
            {
                continue;
            }
            let mut toks = p.split_whitespace();
            let name = toks
                .next()
                .unwrap_or("")
                .trim_matches(|c| matches!(c, '`' | '"' | '[' | ']'))
                .to_string();
            let ty = toks.next().unwrap_or("").trim_end_matches(',').to_string();
            if name.is_empty() {
                continue;
            }
            if let Some(r) = refs.captures(p) {
                out.relations.push(Relation {
                    id: item_id("relation", rel, &format!("{table}.{name}")),
                    source: at(rel, src, whole.start()),
                    from: table.clone(),
                    to: r[1].rsplit('.').next().unwrap_or(&r[1]).to_string(),
                    kind: RelationKind::ManyToOne,
                    field: name.clone(),
                });
            }
            let default = up.find("DEFAULT ").map(|i| {
                p[i + 8..]
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_string()
            });
            fields.push(Field {
                ty: normalise_type(&ty),
                source_type: ty,
                required: up.contains("NOT NULL") || up.contains("PRIMARY KEY"),
                unique: up.contains("UNIQUE") || up.contains("PRIMARY KEY"),
                default,
                name,
            });
        }
        if !fields.is_empty() {
            out.entities.push(Entity {
                id: item_id("entity", rel, &table),
                source: at(rel, src, whole.start()),
                name: table,
                fields,
            });
        }
    }
}

/// Split on commas that are not inside parentheses.
fn split_top(body: &str) -> Vec<&str> {
    let (mut depth, mut start, mut parts) = (0i32, 0usize, Vec::new());
    for (i, ch) in body.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&body[start..]);
    parts
}

fn prisma(rel: &str, src: &str, out: &mut CapabilityMap) {
    let model = Regex::new(r"(?s)model\s+(\w+)\s*\{(.*?)\n\}").expect("static regex");
    let names: Vec<String> = model.captures_iter(src).map(|m| m[1].to_string()).collect();
    for m in model.captures_iter(src) {
        let (name, body) = (m[1].to_string(), &m[2]);
        let start = m.get(0).map_or(0, |w| w.start());
        let mut fields = Vec::new();
        for l in body
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with("//") && !l.starts_with("@@"))
        {
            let mut t = l.split_whitespace();
            let (Some(fname), Some(ty)) = (t.next(), t.next()) else {
                continue;
            };
            let base = ty.trim_end_matches('?').trim_end_matches("[]");
            let list = ty.ends_with("[]");
            if names.iter().any(|n| n == base) {
                if !list && l.contains("@relation") {
                    out.relations.push(Relation {
                        id: item_id("relation", rel, &format!("{name}.{fname}")),
                        source: at(rel, src, start),
                        from: name.clone(),
                        to: base.to_string(),
                        kind: if l.contains("@unique") {
                            RelationKind::OneToOne
                        } else {
                            RelationKind::ManyToOne
                        },
                        field: fname.to_string(),
                    });
                }
                continue;
            }
            fields.push(Field {
                name: fname.to_string(),
                ty: normalise_type(base),
                source_type: ty.to_string(),
                required: !ty.ends_with('?') && !list,
                unique: l.contains("@unique") || l.contains("@id"),
                default: l
                    .split("@default(")
                    .nth(1)
                    .and_then(|d| d.rsplit_once(')'))
                    .map(|d| d.0.to_string()),
            });
        }
        if !fields.is_empty() {
            out.entities.push(Entity {
                id: item_id("entity", rel, &name),
                source: at(rel, src, start),
                name,
                fields,
            });
        }
    }
    if !names.is_empty() && !out.repo.stack.iter().any(|s| s == "prisma") {
        out.repo.stack.push("prisma".into());
    }
}
