//! PHP: Laravel Eloquent models, `Route::` calls, `Schema::create` migrations.

use regex::Regex;
use tree_sitter::{Node, Parser};

use super::{Analyzer, normalise_type, path_params, source, text, unquote, walk};
use crate::map::{Arg, CapabilityMap, Endpoint, Entity, Field, Relation, RelationKind, item_id};

pub struct Php;

impl Analyzer for Php {
    fn language(&self) -> &'static str {
        "php"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &["php"]
    }
    fn analyze(&self, rel: &str, src: &str, out: &mut CapabilityMap) {
        let mut parser = Parser::new();
        if parser
            .set_language(&tree_sitter_php::LANGUAGE_PHP.into())
            .is_err()
        {
            return;
        }
        let Some(tree) = parser.parse(src, None) else {
            return;
        };
        walk(tree.root_node(), &mut |n| match n.kind() {
            "class_declaration" => eloquent(rel, src, n, out),
            "scoped_call_expression" => scoped(rel, src, n, out),
            _ => {}
        });
    }
}

fn arg_nodes<'a>(call: Node<'a>) -> Vec<Node<'a>> {
    let Some(args) = call.child_by_field_name("arguments") else {
        return vec![];
    };
    let mut cur = args.walk();
    args.named_children(&mut cur)
        .map(|a| a.named_child(0).unwrap_or(a))
        .collect()
}

fn eloquent(rel: &str, src: &str, n: Node, out: &mut CapabilityMap) {
    let Some(name) = n
        .child_by_field_name("name")
        .map(|c| text(c, src).to_string())
    else {
        return;
    };
    let mut cur = n.walk();
    let extends_model = n.children(&mut cur).any(|c| {
        c.kind() == "base_clause"
            && (text(c, src).contains("Model") || text(c, src).contains("Authenticatable"))
    });
    if !extends_model {
        return;
    }
    let body = text(n, src);
    let list = |var: &str| -> Option<String> {
        let re = Regex::new(&format!(r"(?s)\${var}\s*=\s*\[(.*?)\]\s*;")).ok()?;
        re.captures(body).map(|c| c[1].to_string())
    };
    let quoted = Regex::new(r#"['"]([\w]+)['"]"#).expect("static regex");
    let pairs = Regex::new(r#"['"](\w+)['"]\s*=>\s*['"]([\w:,]+)['"]"#).expect("static regex");
    let casts: Vec<(String, String)> = list("casts")
        .map(|c| {
            pairs
                .captures_iter(&c)
                .map(|m| (m[1].to_string(), m[2].to_string()))
                .collect()
        })
        .unwrap_or_default();
    let fields: Vec<Field> = list("fillable")
        .map(|f| {
            quoted
                .captures_iter(&f)
                .map(|m| {
                    let fname = m[1].to_string();
                    let cast = casts
                        .iter()
                        .find(|(k, _)| *k == fname)
                        .map(|(_, v)| v.clone());
                    let source_type = cast.unwrap_or_else(|| "mixed".into());
                    Field {
                        ty: normalise_type(&source_type),
                        name: fname,
                        source_type,
                        required: false,
                        unique: false,
                        default: None,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let rels = Regex::new(r"function\s+(\w+)\s*\([^)]*\)[^{]*\{[^}]*?\$this->(belongsTo|hasOne|belongsToMany)\(\s*([\w\\]+)::class").expect("static regex");
    for c in rels.captures_iter(body) {
        let kind = match &c[2] {
            "belongsTo" => RelationKind::ManyToOne,
            "hasOne" => RelationKind::OneToOne,
            _ => RelationKind::ManyToMany,
        };
        let to = c[3].rsplit('\\').next().unwrap_or(&c[3]).to_string();
        out.relations.push(Relation {
            id: item_id("relation", rel, &format!("{name}.{}", &c[1])),
            source: source(rel, n),
            from: name.clone(),
            to,
            kind,
            field: c[1].to_string(),
        });
    }
    if !fields.is_empty() || out.relations.iter().any(|r| r.from == name) {
        out.entities.push(Entity {
            id: item_id("entity", rel, &name),
            source: source(rel, n),
            name,
            fields,
        });
        if !out.repo.stack.iter().any(|s| s == "laravel") {
            out.repo.stack.push("laravel".into());
        }
    }
}

fn scoped(rel: &str, src: &str, n: Node, out: &mut CapabilityMap) {
    let (Some(scope), Some(name)) = (
        n.child_by_field_name("scope"),
        n.child_by_field_name("name"),
    ) else {
        return;
    };
    let (scope, name) = (text(scope, src), text(name, src));
    let args = arg_nodes(n);
    match (scope, name) {
        ("Route", "get" | "post" | "put" | "patch" | "delete" | "any" | "options") => {
            let Some(path) = args.first().map(|a| unquote(text(*a, src))) else {
                return;
            };
            let handler = args.get(1).map(|h| handler_name(text(*h, src)));
            route(rel, n, out, &name.to_ascii_uppercase(), &path, handler);
        }
        ("Route", "resource" | "apiResource") => {
            let Some(res) = args.first().map(|a| unquote(text(*a, src))) else {
                return;
            };
            let ctrl = args
                .get(1)
                .map(|h| handler_name(text(*h, src)))
                .unwrap_or_default();
            let mut table: Vec<(&str, String, &str)> = vec![
                ("GET", format!("/{res}"), "index"),
                ("POST", format!("/{res}"), "store"),
                ("GET", format!("/{res}/{{id}}"), "show"),
                ("PUT", format!("/{res}/{{id}}"), "update"),
                ("DELETE", format!("/{res}/{{id}}"), "destroy"),
            ];
            if name == "resource" {
                table.push(("GET", format!("/{res}/create"), "create"));
                table.push(("GET", format!("/{res}/{{id}}/edit"), "edit"));
            }
            for (m, p, a) in table {
                route(rel, n, out, m, &p, Some(format!("{ctrl}@{a}")));
            }
        }
        ("Schema", "create") => {
            let Some(table) = args.first().map(|a| unquote(text(*a, src))) else {
                return;
            };
            migration(rel, n, text(n, src), &table, out);
        }
        _ => {}
    }
}

fn handler_name(raw: &str) -> String {
    let re =
        Regex::new(r"\[\s*([\w\\]+)::class\s*,\s*['\x22](\w+)['\x22]\s*\]").expect("static regex");
    if let Some(c) = re.captures(raw) {
        return format!("{}@{}", c[1].rsplit('\\').next().unwrap_or(&c[1]), &c[2]);
    }
    let t = unquote(raw);
    if t.contains("::class") {
        t.replace("::class", "")
    } else if raw.contains("function") || raw.contains("fn") {
        "inline".into()
    } else {
        t
    }
}

fn route(
    rel: &str,
    n: Node,
    out: &mut CapabilityMap,
    method: &str,
    path: &str,
    handler: Option<String>,
) {
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    out.endpoints.push(Endpoint {
        id: item_id(
            "endpoint",
            rel,
            &format!("{method} {path} {}", handler.as_deref().unwrap_or("")),
        ),
        source: source(rel, n),
        method: method.to_string(),
        params: path_params(&path)
            .into_iter()
            .map(|name| Arg {
                name,
                ty: None,
                required: true,
                default: None,
            })
            .collect(),
        path,
        handler,
        auth: None,
        entity: None,
    });
    if !out.repo.stack.iter().any(|s| s == "laravel") {
        out.repo.stack.push("laravel".into());
    }
}

fn migration(rel: &str, n: Node, body: &str, table: &str, out: &mut CapabilityMap) {
    let col = Regex::new(r#"\$table->(\w+)\(\s*['"]([\w]+)['"]([^;]*);"#).expect("static regex");
    let mut fields = Vec::new();
    for c in col.captures_iter(body) {
        let (kind, cname, rest) = (&c[1], &c[2], &c[3]);
        if matches!(kind, "index" | "primary" | "foreign" | "dropColumn") {
            continue;
        }
        if kind == "foreignId" {
            let to = rest
                .split("constrained(")
                .nth(1)
                .and_then(|r| r.split(')').next())
                .map(unquote)
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| cname.trim_end_matches("_id").to_string() + "s");
            out.relations.push(Relation {
                id: item_id("relation", rel, &format!("{table}.{cname}")),
                source: source(rel, n),
                from: table.to_string(),
                to,
                kind: RelationKind::ManyToOne,
                field: cname.to_string(),
            });
        }
        fields.push(Field {
            name: cname.to_string(),
            ty: if kind == "foreignId" {
                Some("int".into())
            } else {
                normalise_type(kind)
            },
            source_type: kind.to_string(),
            required: !rest.contains("nullable("),
            unique: rest.contains("unique("),
            default: rest
                .split("default(")
                .nth(1)
                .and_then(|d| d.split(')').next())
                .map(str::to_string),
        });
    }
    if body.contains("$table->id(") {
        fields.insert(
            0,
            Field {
                name: "id".into(),
                ty: Some("int".into()),
                source_type: "id".into(),
                required: true,
                unique: true,
                default: None,
            },
        );
    }
    if body.contains("$table->timestamps(") {
        for t in ["created_at", "updated_at"] {
            fields.push(Field {
                name: t.into(),
                ty: Some("datetime".into()),
                source_type: "timestamps".into(),
                required: false,
                unique: false,
                default: None,
            });
        }
    }
    if !fields.is_empty() {
        out.entities.push(Entity {
            id: item_id("entity", rel, table),
            source: source(rel, n),
            name: table.to_string(),
            fields,
        });
    }
}
