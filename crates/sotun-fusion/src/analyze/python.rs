//! Python: Django / SQLAlchemy / Pydantic models, FastAPI / Flask / Django routes, argparse / click / typer.

use tree_sitter::{Node, Parser};

use super::{Analyzer, is_optional_type, normalise_type, path_params, source, text, unquote, walk};
use crate::map::{
    Arg, CapabilityMap, Command, Endpoint, Entity, Field, Relation, RelationKind, item_id,
};

pub struct Python;

impl Analyzer for Python {
    fn language(&self) -> &'static str {
        "python"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &["py"]
    }
    fn analyze(&self, rel: &str, src: &str, out: &mut CapabilityMap) {
        let mut parser = Parser::new();
        if parser
            .set_language(&tree_sitter_python::LANGUAGE.into())
            .is_err()
        {
            return;
        }
        let Some(tree) = parser.parse(src, None) else {
            return;
        };
        let is_urls = rel
            .rsplit('/')
            .next()
            .is_some_and(|f| f.starts_with("urls"));
        let mut argparse: Option<Command> = None;
        walk(tree.root_node(), &mut |n| match n.kind() {
            "class_definition" => class(rel, src, n, out),
            "decorated_definition" => decorated(rel, src, n, out),
            "call" => {
                let f = n
                    .child_by_field_name("function")
                    .map_or("", |f| text(f, src));
                if is_urls && matches!(f, "path" | "re_path" | "url") {
                    django_url(rel, src, n, out);
                } else if f.ends_with(".add_argument") {
                    let cmd = argparse.get_or_insert_with(|| {
                        let stem = rel
                            .rsplit('/')
                            .next()
                            .unwrap_or(rel)
                            .trim_end_matches(".py");
                        Command {
                            id: item_id("command", rel, stem),
                            source: source(rel, n),
                            name: stem.to_string(),
                            args: vec![],
                        }
                    });
                    if let Some(a) = argparse_arg(src, n) {
                        cmd.args.push(a);
                    }
                } else if f.ends_with(".add_parser")
                    && let Some(name) = positional(n).first().map(|a| unquote(text(*a, src)))
                {
                    out.commands.push(Command {
                        id: item_id("command", rel, &name),
                        source: source(rel, n),
                        name,
                        args: vec![],
                    });
                }
            }
            _ => {}
        });
        if let Some(c) = argparse {
            out.commands.push(c);
        }
    }
}

// ---- call arguments ---------------------------------------------------------------------------

fn positional(call: Node) -> Vec<Node> {
    let Some(args) = call.child_by_field_name("arguments") else {
        return vec![];
    };
    let mut cur = args.walk();
    args.named_children(&mut cur)
        .filter(|c| c.kind() != "keyword_argument" && c.kind() != "comment")
        .collect()
}

fn keywords<'a>(call: Node<'a>, src: &str) -> Vec<(String, Node<'a>)> {
    let Some(args) = call.child_by_field_name("arguments") else {
        return vec![];
    };
    let mut cur = args.walk();
    args.named_children(&mut cur)
        .filter(|c| c.kind() == "keyword_argument")
        .filter_map(|c| {
            let name = text(c.child_by_field_name("name")?, src).to_string();
            Some((name, c.child_by_field_name("value")?))
        })
        .collect()
}

fn kw<'a>(kws: &'a [(String, Node<'a>)], name: &str) -> Option<Node<'a>> {
    kws.iter().find(|(k, _)| k == name).map(|(_, v)| *v)
}

fn is_true(n: Option<Node>, src: &str) -> bool {
    n.is_some_and(|n| text(n, src) == "True")
}

// ---- classes ----------------------------------------------------------------------------------

struct Assign<'a> {
    name: String,
    annotation: Option<String>,
    value: Option<Node<'a>>,
}

fn class_assignments<'a>(body: Node<'a>, src: &str) -> Vec<Assign<'a>> {
    let mut out = Vec::new();
    let mut cur = body.walk();
    for stmt in body.named_children(&mut cur) {
        if stmt.kind() != "expression_statement" {
            continue;
        }
        let Some(a) = stmt.named_child(0).filter(|a| a.kind() == "assignment") else {
            continue;
        };
        let Some(left) = a
            .child_by_field_name("left")
            .filter(|l| l.kind() == "identifier")
        else {
            continue;
        };
        out.push(Assign {
            name: text(left, src).to_string(),
            annotation: a
                .child_by_field_name("type")
                .map(|t| text(t, src).to_string()),
            value: a.child_by_field_name("right"),
        });
    }
    out
}

fn class(rel: &str, src: &str, n: Node, out: &mut CapabilityMap) {
    let (Some(name), Some(body)) = (n.child_by_field_name("name"), n.child_by_field_name("body"))
    else {
        return;
    };
    let name = text(name, src).to_string();
    let bases = n
        .child_by_field_name("superclasses")
        .map_or("", |b| text(b, src))
        .to_string();
    let assigns = class_assignments(body, src);
    let calls_fn = |a: &Assign| {
        a.value
            .filter(|v| v.kind() == "call")
            .and_then(|v| v.child_by_field_name("function"))
            .map(|f| text(f, src).to_string())
    };
    let kind = if bases.contains("models.Model")
        || bases.contains("(Model)")
            && assigns
                .iter()
                .any(|a| calls_fn(a).is_some_and(|f| f.starts_with("models.")))
    {
        "django"
    } else if bases.contains("BaseModel") || bases.contains("SQLModel") {
        "pydantic"
    } else if assigns
        .iter()
        .any(|a| calls_fn(a).is_some_and(|f| f.ends_with("Column") || f.ends_with("mapped_column")))
    {
        "sqlalchemy"
    } else {
        return;
    };
    let mut fields = Vec::new();
    for a in &assigns {
        let call = a.value.filter(|v| v.kind() == "call");
        let fname = call
            .and_then(|c| c.child_by_field_name("function"))
            .map_or("", |f| text(f, src));
        let short = fname.rsplit('.').next().unwrap_or(fname);
        match kind {
            "django" if fname.starts_with("models.") => {
                let Some(call) = call else { continue };
                let kws = keywords(call, src);
                if matches!(short, "ForeignKey" | "OneToOneField" | "ManyToManyField") {
                    let to = positional(call)
                        .first()
                        .map(|t| unquote(text(*t, src)))
                        .unwrap_or_default();
                    let to = to.rsplit('.').next().unwrap_or(&to).to_string();
                    let rk = match short {
                        "OneToOneField" => RelationKind::OneToOne,
                        "ManyToManyField" => RelationKind::ManyToMany,
                        _ => RelationKind::ManyToOne,
                    };
                    out.relations.push(Relation {
                        id: item_id("relation", rel, &format!("{name}.{}", a.name)),
                        source: source(rel, call),
                        from: name.clone(),
                        to,
                        kind: rk,
                        field: a.name.clone(),
                    });
                }
                fields.push(Field {
                    name: a.name.clone(),
                    ty: normalise_type(short),
                    source_type: short.to_string(),
                    required: !is_true(kw(&kws, "null"), src)
                        && !is_true(kw(&kws, "blank"), src)
                        && kw(&kws, "default").is_none(),
                    unique: is_true(kw(&kws, "unique"), src)
                        || is_true(kw(&kws, "primary_key"), src),
                    default: kw(&kws, "default").map(|d| text(d, src).to_string()),
                });
            }
            "sqlalchemy" if short == "Column" || short == "mapped_column" => {
                let Some(call) = call else { continue };
                let kws = keywords(call, src);
                let pos = positional(call);
                let ty = pos
                    .iter()
                    .find(|p| {
                        !matches!(p.kind(), "string")
                            && !text(**p, src).starts_with("ForeignKey")
                            && !text(**p, src).starts_with("sa.ForeignKey")
                    })
                    .map(|p| text(*p, src).to_string())
                    .or_else(|| a.annotation.clone())
                    .unwrap_or_default();
                let mut fk = None;
                walk(call, &mut |c| {
                    if c.kind() == "call"
                        && c.child_by_field_name("function")
                            .is_some_and(|f| text(f, src).ends_with("ForeignKey"))
                    {
                        fk = positional(c).first().map(|t| unquote(text(*t, src)));
                    }
                });
                if let Some(target) = fk {
                    let table = target.split('.').next().unwrap_or(&target).to_string();
                    out.relations.push(Relation {
                        id: item_id("relation", rel, &format!("{name}.{}", a.name)),
                        source: source(rel, call),
                        from: name.clone(),
                        to: table,
                        kind: RelationKind::ManyToOne,
                        field: a.name.clone(),
                    });
                }
                let pk = is_true(kw(&kws, "primary_key"), src);
                let nullable_false = kw(&kws, "nullable").is_some_and(|v| text(v, src) == "False");
                let optional = a.annotation.as_deref().is_some_and(is_optional_type);
                fields.push(Field {
                    name: a.name.clone(),
                    ty: normalise_type(&ty),
                    source_type: ty,
                    required: pk
                        || nullable_false
                        || (kw(&kws, "nullable").is_none()
                            && !optional
                            && kw(&kws, "default").is_none()),
                    unique: pk || is_true(kw(&kws, "unique"), src),
                    default: kw(&kws, "default").map(|d| text(d, src).to_string()),
                });
            }
            "pydantic"
                if a.annotation.is_some()
                    && !a.name.starts_with('_')
                    && a.name != "model_config" =>
            {
                let ann = a.annotation.clone().unwrap_or_default();
                fields.push(Field {
                    name: a.name.clone(),
                    ty: normalise_type(&ann),
                    required: a.value.is_none() && !is_optional_type(&ann),
                    unique: false,
                    default: a.value.map(|v| text(v, src).to_string()),
                    source_type: ann,
                });
            }
            _ => {}
        }
    }
    if fields.is_empty() {
        return;
    }
    out.entities.push(Entity {
        id: item_id("entity", rel, &name),
        source: source(rel, n),
        name,
        fields,
    });
    let stack = match kind {
        "django" => "django",
        "pydantic" => "pydantic",
        _ => "sqlalchemy",
    };
    if !out.repo.stack.iter().any(|s| s == stack) {
        out.repo.stack.push(stack.to_string());
    }
}

// ---- functions with decorators: routes and commands ------------------------------------------

fn py_params(func: Node, src: &str) -> Vec<Arg> {
    let Some(params) = func.child_by_field_name("parameters") else {
        return vec![];
    };
    let mut out = Vec::new();
    let mut cur = params.walk();
    for p in params.named_children(&mut cur) {
        let (name, ty, default) = match p.kind() {
            "identifier" => (text(p, src).to_string(), None, None),
            "typed_parameter" => {
                let id = p.named_child(0).map_or("", |c| text(c, src));
                (
                    id.to_string(),
                    p.child_by_field_name("type")
                        .map(|t| text(t, src).to_string()),
                    None,
                )
            }
            "default_parameter" => (
                p.child_by_field_name("name")
                    .map_or(String::new(), |c| text(c, src).to_string()),
                None,
                p.child_by_field_name("value")
                    .map(|v| text(v, src).to_string()),
            ),
            "typed_default_parameter" => (
                p.child_by_field_name("name")
                    .map_or(String::new(), |c| text(c, src).to_string()),
                p.child_by_field_name("type")
                    .map(|t| text(t, src).to_string()),
                p.child_by_field_name("value")
                    .map(|v| text(v, src).to_string()),
            ),
            _ => continue,
        };
        if matches!(name.as_str(), "self" | "cls" | "request" | "db" | "session") || name.is_empty()
        {
            continue;
        }
        out.push(Arg {
            required: default.is_none() && !ty.as_deref().is_some_and(is_optional_type),
            name,
            ty,
            default,
        });
    }
    out
}

fn decorated(rel: &str, src: &str, n: Node, out: &mut CapabilityMap) {
    let Some(func) = n
        .child_by_field_name("definition")
        .filter(|d| d.kind() == "function_definition")
    else {
        return;
    };
    let Some(fname) = func
        .child_by_field_name("name")
        .map(|f| text(f, src).to_string())
    else {
        return;
    };
    let mut cur = n.walk();
    let decorators: Vec<Node> = n
        .children(&mut cur)
        .filter(|c| c.kind() == "decorator")
        .collect();
    let auth = decorators
        .iter()
        .map(|d| text(*d, src))
        .find(|t| {
            t.contains("login_required")
                || t.contains("jwt_required")
                || t.contains("permission_required")
        })
        .map(|t| t.trim_start_matches('@').to_string());
    let params = py_params(func, src);
    let has_depends_auth = text(func, src)
        .lines()
        .next()
        .is_some_and(|l| l.contains("get_current_user"))
        || func
            .child_by_field_name("parameters")
            .is_some_and(|p| text(p, src).contains("get_current"));
    let mut click_args: Vec<Arg> = Vec::new();
    let mut command_name: Option<(String, Node)> = None;

    for d in &decorators {
        let Some(call) = d.named_child(0).filter(|c| c.kind() == "call") else {
            // bare `@app.command` / `@click.command`
            if let Some(e) = d.named_child(0).filter(|c| c.kind() == "attribute")
                && text(e, src).ends_with(".command")
            {
                command_name = Some((fname.clone(), *d));
            }
            continue;
        };
        let f = call
            .child_by_field_name("function")
            .map_or("", |f| text(f, src));
        let attr = f.rsplit('.').next().unwrap_or(f);
        let pos = positional(call);
        let first = pos
            .first()
            .filter(|a| a.kind() == "string")
            .map(|a| unquote(text(*a, src)));
        match attr {
            "get" | "post" | "put" | "delete" | "patch" | "route" | "head" | "options"
                if f.contains('.') && first.is_some() =>
            {
                let path = first.clone().unwrap_or_default();
                let kws = keywords(call, src);
                let mut methods: Vec<String> = if attr == "route" {
                    kw(&kws, "methods").map_or_else(
                        || vec!["GET".to_string()],
                        |m| {
                            let mut v = Vec::new();
                            walk(m, &mut |s| {
                                if s.kind() == "string" {
                                    v.push(unquote(text(s, src)).to_ascii_uppercase());
                                }
                            });
                            v
                        },
                    )
                } else {
                    vec![attr.to_ascii_uppercase()]
                };
                if methods.is_empty() {
                    methods.push("GET".into());
                }
                for method in methods {
                    let mut ps = params.clone();
                    for pp in path_params(&path) {
                        if !ps.iter().any(|p| p.name == pp) {
                            ps.push(Arg {
                                name: pp,
                                ty: None,
                                required: true,
                                default: None,
                            });
                        }
                    }
                    out.endpoints.push(Endpoint {
                        id: item_id("endpoint", rel, &format!("{method} {path} {fname}")),
                        source: source(rel, *d),
                        method,
                        path: path.clone(),
                        handler: Some(fname.clone()),
                        params: ps,
                        auth: auth
                            .clone()
                            .or_else(|| has_depends_auth.then(|| "depends".to_string())),
                        entity: None,
                    });
                }
                let stack = if attr == "route" { "flask" } else { "fastapi" };
                if !out.repo.stack.iter().any(|s| s == stack) {
                    out.repo.stack.push(stack.to_string());
                }
            }
            "command" | "group" => {
                command_name = Some((first.unwrap_or_else(|| fname.clone()), *d))
            }
            "option" | "argument"
                if f.starts_with("click.") || f == "option" || f == "argument" =>
            {
                let raw: Vec<String> = pos
                    .iter()
                    .filter(|a| a.kind() == "string")
                    .map(|a| unquote(text(*a, src)))
                    .collect();
                let name = raw
                    .iter()
                    .find(|r| r.starts_with("--"))
                    .or_else(|| raw.first())
                    .map(|r| r.trim_start_matches('-').replace('-', "_"))
                    .unwrap_or_default();
                let kws = keywords(call, src);
                click_args.push(Arg {
                    name,
                    ty: kw(&kws, "type").map(|t| text(t, src).to_string()),
                    required: attr == "argument"
                        && !kw(&kws, "required").is_some_and(|v| text(v, src) == "False")
                        || is_true(kw(&kws, "required"), src),
                    default: kw(&kws, "default").map(|d| text(d, src).to_string()),
                });
            }
            _ => {}
        }
    }
    if let Some((name, at)) = command_name {
        let args = if click_args.is_empty() {
            params
        } else {
            click_args
        };
        out.commands.push(Command {
            id: item_id("command", rel, &name),
            source: source(rel, at),
            name,
            args,
        });
    }
}

fn django_url(rel: &str, src: &str, call: Node, out: &mut CapabilityMap) {
    let pos = positional(call);
    let (Some(p), Some(h)) = (pos.first(), pos.get(1)) else {
        return;
    };
    if p.kind() != "string" {
        return;
    }
    let path = unquote(text(*p, src));
    let handler = text(*h, src)
        .split('(')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if handler.starts_with("include") {
        return;
    }
    out.endpoints.push(Endpoint {
        id: item_id("endpoint", rel, &format!("ANY {path} {handler}")),
        source: source(rel, call),
        method: "ANY".into(),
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
        handler: Some(handler),
        auth: None,
        entity: None,
    });
    if !out.repo.stack.iter().any(|s| s == "django") {
        out.repo.stack.push("django".into());
    }
}

fn argparse_arg(src: &str, call: Node) -> Option<Arg> {
    let pos = positional(call);
    let kws = keywords(call, src);
    let first = pos
        .iter()
        .find(|a| a.kind() == "string")
        .map(|a| unquote(text(*a, src)))?;
    let long = pos
        .iter()
        .filter(|a| a.kind() == "string")
        .map(|a| unquote(text(*a, src)))
        .find(|s| s.starts_with("--"))
        .unwrap_or(first.clone());
    let positional_arg = !first.starts_with('-');
    Some(Arg {
        name: long.trim_start_matches('-').replace('-', "_"),
        ty: kw(&kws, "type").map(|t| text(t, src).to_string()),
        required: positional_arg || is_true(kw(&kws, "required"), src),
        default: kw(&kws, "default").map(|d| text(d, src).to_string()),
    })
}
