//! JavaScript / TypeScript: Express routes, commander commands, TypeORM entities.

use regex::Regex;
use tree_sitter::{Node, Parser};

use super::{Analyzer, line_of, normalise_type, path_params, source, text, unquote, walk};
use crate::map::{
    Arg, CapabilityMap, Command, Endpoint, Entity, Field, Relation, RelationKind, item_id,
};

pub struct Js {
    pub typescript: bool,
}

impl Analyzer for Js {
    fn language(&self) -> &'static str {
        if self.typescript {
            "typescript"
        } else {
            "javascript"
        }
    }
    fn extensions(&self) -> &'static [&'static str] {
        if self.typescript {
            &["ts", "tsx"]
        } else {
            &["js", "mjs", "cjs", "jsx"]
        }
    }
    fn analyze(&self, rel: &str, src: &str, out: &mut CapabilityMap) {
        if rel.ends_with(".d.ts") {
            return;
        }
        let lang = if self.typescript {
            if rel.ends_with(".tsx") {
                tree_sitter_typescript::LANGUAGE_TSX
            } else {
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT
            }
        } else {
            tree_sitter_javascript::LANGUAGE
        };
        let mut parser = Parser::new();
        if parser.set_language(&lang.into()).is_err() {
            return;
        }
        let Some(tree) = parser.parse(src, None) else {
            return;
        };
        // commander events are collected, then replayed in source order (chains parse inside-out)
        let mut events: Vec<(usize, &'static str, String, Node)> = Vec::new();
        walk(tree.root_node(), &mut |n| match n.kind() {
            "call_expression" => call(rel, src, n, out, &mut events),
            "class_declaration" | "abstract_class_declaration" => typeorm(rel, src, n, out),
            _ => {}
        });
        events.sort_by_key(|e| e.0);
        let mut current: Option<Command> = None;
        let flush = |cur: &mut Option<Command>, out: &mut CapabilityMap| {
            if let Some(c) = cur.take() {
                out.commands.push(c);
            }
        };
        for (_, kind, raw, node) in events {
            match kind {
                "command" => {
                    flush(&mut current, out);
                    let mut parts = raw.split_whitespace();
                    let name = parts.next().unwrap_or("").to_string();
                    let args = parts.filter_map(angle_arg).collect();
                    current = Some(Command {
                        id: item_id("command", rel, &name),
                        source: source(rel, node),
                        name,
                        args,
                    });
                }
                _ => {
                    let cmd = current.get_or_insert_with(|| Command {
                        id: item_id("command", rel, "main"),
                        source: source(rel, node),
                        name: "main".into(),
                        args: vec![],
                    });
                    if kind == "argument" {
                        cmd.args.extend(angle_arg(&raw));
                    } else if let Some(a) = option_arg(&raw, kind == "required") {
                        cmd.args.push(a);
                    }
                }
            }
        }
        flush(&mut current, out);
    }
}

fn angle_arg(tok: &str) -> Option<Arg> {
    let required = tok.starts_with('<');
    let name = tok
        .trim_matches(|c| matches!(c, '<' | '>' | '[' | ']' | '.'))
        .to_string();
    (!name.is_empty() && (required || tok.starts_with('['))).then_some(Arg {
        name,
        ty: None,
        required,
        default: None,
    })
}

fn option_arg(flags: &str, required: bool) -> Option<Arg> {
    let long = flags
        .split([',', ' '])
        .find(|t| t.starts_with("--"))
        .or_else(|| flags.split([',', ' ']).find(|t| t.starts_with('-')))?;
    let takes_value = flags.contains('<') || flags.contains('[');
    Some(Arg {
        name: long.trim_start_matches('-').replace('-', "_"),
        ty: Some(if takes_value { "string" } else { "bool" }.into()),
        required,
        default: None,
    })
}

fn call<'t>(
    rel: &str,
    src: &str,
    n: Node<'t>,
    out: &mut CapabilityMap,
    events: &mut Vec<(usize, &'static str, String, Node<'t>)>,
) {
    let Some(f) = n
        .child_by_field_name("function")
        .filter(|f| f.kind() == "member_expression")
    else {
        return;
    };
    let (Some(obj), Some(prop)) = (
        f.child_by_field_name("object"),
        f.child_by_field_name("property"),
    ) else {
        return;
    };
    let prop_txt = text(prop, src);
    let Some(args) = n.child_by_field_name("arguments") else {
        return;
    };
    let mut cur = args.walk();
    let list: Vec<Node> = args
        .named_children(&mut cur)
        .filter(|a| a.kind() != "comment")
        .collect();
    let first_str = list
        .first()
        .filter(|a| matches!(a.kind(), "string" | "template_string"))
        .map(|a| unquote(text(*a, src)));

    match prop_txt {
        "get" | "post" | "put" | "delete" | "patch" | "all" | "head" | "options" => {
            let Some(path) = first_str.filter(|p| p.starts_with('/') || p == "*") else {
                return;
            };
            let o = text(obj, src).to_ascii_lowercase();
            if !(o.contains("app")
                || o.contains("router")
                || o.contains("route")
                || o.contains("server"))
            {
                return;
            }
            let handler = list
                .last()
                .filter(|h| {
                    list.len() > 1 && matches!(h.kind(), "identifier" | "member_expression")
                })
                .map(|h| text(*h, src).to_string());
            let method = prop_txt.to_ascii_uppercase();
            out.endpoints.push(Endpoint {
                id: item_id("endpoint", rel, &format!("{method} {path} {}", line_of(n))),
                source: source(rel, n),
                method,
                params: path_params(&path)
                    .into_iter()
                    .map(|name| Arg {
                        name,
                        ty: Some("string".into()),
                        required: true,
                        default: None,
                    })
                    .collect(),
                path,
                handler: handler.or_else(|| Some("inline".into())),
                auth: None,
                entity: None,
            });
            if !out.repo.stack.iter().any(|s| s == "express") {
                out.repo.stack.push("express".into());
            }
        }
        "command" | "argument" | "option" | "requiredOption" => {
            let Some(raw) = first_str else { return };
            if prop_txt == "command"
                && !text(obj, src).contains("program")
                && !text(obj, src).contains("command")
                && !text(obj, src).contains("cli")
            {
                return;
            }
            let kind = match prop_txt {
                "requiredOption" => "required",
                other => other,
            };
            let kind: &'static str = match kind {
                "command" => "command",
                "argument" => "argument",
                "required" => "required",
                _ => "option",
            };
            events.push((prop.start_byte(), kind, raw, n));
            if !out.repo.stack.iter().any(|s| s == "commander") {
                out.repo.stack.push("commander".into());
            }
        }
        _ => {}
    }
}

fn typeorm(rel: &str, src: &str, n: Node, out: &mut CapabilityMap) {
    let has_entity = |node: Node| {
        let mut c = node.walk();
        node.children(&mut c)
            .any(|c| c.kind() == "decorator" && text(c, src).starts_with("@Entity"))
    };
    let is_entity = has_entity(n)
        || n.parent()
            .is_some_and(|p| p.kind() == "export_statement" && has_entity(p));
    if !is_entity {
        return;
    }
    let (Some(name), Some(body)) = (n.child_by_field_name("name"), n.child_by_field_name("body"))
    else {
        return;
    };
    let name = text(name, src).to_string();
    let target = Regex::new(r"=>\s*(\w+)").expect("static regex");
    let mut fields = Vec::new();
    let mut cur = body.walk();
    for member in body.named_children(&mut cur) {
        if !matches!(
            member.kind(),
            "public_field_definition" | "field_definition"
        ) {
            continue;
        }
        let Some(fname) = member
            .child_by_field_name("name")
            .map(|c| text(c, src).to_string())
        else {
            continue;
        };
        let ty = member
            .child_by_field_name("type")
            .map_or(String::new(), |t| {
                text(t, src).trim_start_matches(':').trim().to_string()
            });
        let mut mc = member.walk();
        for d in member.children(&mut mc).filter(|c| c.kind() == "decorator") {
            let dt = text(d, src);
            let rk = if dt.starts_with("@ManyToOne") {
                Some(RelationKind::ManyToOne)
            } else if dt.starts_with("@OneToOne") {
                Some(RelationKind::OneToOne)
            } else if dt.starts_with("@ManyToMany") {
                Some(RelationKind::ManyToMany)
            } else {
                None
            };
            if let Some(kind) = rk {
                if let Some(c) = target.captures(dt) {
                    out.relations.push(Relation {
                        id: item_id("relation", rel, &format!("{name}.{fname}")),
                        source: source(rel, d),
                        from: name.clone(),
                        to: c[1].to_string(),
                        kind,
                        field: fname.clone(),
                    });
                }
            } else if dt.starts_with("@Column")
                || dt.starts_with("@PrimaryGeneratedColumn")
                || dt.starts_with("@PrimaryColumn")
                || dt.contains("DateColumn")
            {
                let pk = dt.starts_with("@Primary");
                fields.push(Field {
                    ty: normalise_type(&ty),
                    source_type: ty.clone(),
                    required: pk || !dt.contains("nullable: true"),
                    unique: pk || dt.contains("unique: true"),
                    default: None,
                    name: fname.clone(),
                });
            }
        }
    }
    if !fields.is_empty() {
        out.entities.push(Entity {
            id: item_id("entity", rel, &name),
            source: source(rel, n),
            name,
            fields,
        });
        if !out.repo.stack.iter().any(|s| s == "typeorm") {
            out.repo.stack.push("typeorm".into());
        }
    }
}
