//! One fixture folder per framework (tests/fixtures/<name>); each test checks exact facts.

use std::path::PathBuf;

use sotun_fusion::analyze::analyze_repo;
use sotun_fusion::map::{CapabilityMap, RelationKind};

fn run(name: &str) -> CapabilityMap {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    analyze_repo(&root, name).0
}

fn ent<'a>(m: &'a CapabilityMap, name: &str) -> &'a sotun_fusion::map::Entity {
    m.entities
        .iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("no entity {name}"))
}

fn field<'a>(e: &'a sotun_fusion::map::Entity, name: &str) -> &'a sotun_fusion::map::Field {
    e.fields
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("no field {name}"))
}

#[test]
fn django_models_relations_urls() {
    let m = run("django");
    assert_eq!(m.entities.len(), 2);
    let c = ent(&m, "Customer");
    assert_eq!(field(c, "email").ty.as_deref(), Some("string"));
    assert!(field(c, "email").unique);
    assert!(!field(c, "notes").required);
    assert!(!field(c, "balance").required);
    assert_eq!(field(c, "balance").ty.as_deref(), Some("decimal"));
    assert_eq!(m.relations.len(), 2);
    let fk = m.relations.iter().find(|r| r.field == "customer").unwrap();
    assert_eq!(
        (fk.from.as_str(), fk.to.as_str(), fk.kind),
        ("Invoice", "Customer", RelationKind::ManyToOne)
    );
    assert!(
        m.relations
            .iter()
            .any(|r| r.kind == RelationKind::ManyToMany && r.to == "Tag")
    );
    assert_eq!(m.endpoints.len(), 2); // include() is skipped
    assert!(
        m.endpoints
            .iter()
            .any(|e| e.path == "invoices/<int:pk>/" && e.params[0].name == "pk")
    );
    assert!(m.repo.stack.contains(&"django".to_string()));
}

#[test]
fn sqlalchemy_columns_and_foreign_keys() {
    let m = run("sqlalchemy");
    assert_eq!(m.entities.len(), 2);
    let u = ent(&m, "User");
    assert!(field(u, "id").unique && field(u, "id").required);
    assert!(field(u, "email").required && field(u, "email").unique);
    assert!(
        field(u, "nick").required,
        "no nullable=False but also no explicit nullable: treated as required unless Optional"
    );
    assert_eq!(m.relations.len(), 1);
    assert_eq!(
        (m.relations[0].from.as_str(), m.relations[0].to.as_str()),
        ("Post", "users")
    );
}

#[test]
fn fastapi_routes_and_pydantic() {
    let m = run("fastapi");
    assert_eq!(m.endpoints.len(), 2);
    let get = m.endpoints.iter().find(|e| e.method == "GET").unwrap();
    assert_eq!(get.path, "/items/{item_id}");
    assert_eq!(get.handler.as_deref(), Some("read_item"));
    assert!(get.params.iter().any(|p| p.name == "item_id" && p.required));
    assert!(get.params.iter().any(|p| p.name == "q" && !p.required));
    let post = m.endpoints.iter().find(|e| e.method == "POST").unwrap();
    assert_eq!(post.auth.as_deref(), Some("depends"));
    let item = ent(&m, "Item");
    assert!(field(item, "name").required);
    assert!(!field(item, "price").required);
    assert!(!field(item, "note").required);
}

#[test]
fn flask_routes_with_methods() {
    let m = run("flask");
    assert_eq!(m.endpoints.len(), 3);
    assert!(
        m.endpoints
            .iter()
            .any(|e| e.method == "GET" && e.path == "/hello/<name>" && e.params[0].name == "name")
    );
    assert!(
        m.endpoints
            .iter()
            .any(|e| e.method == "POST" && e.path == "/save")
    );
    assert!(
        m.endpoints
            .iter()
            .any(|e| e.method == "PUT" && e.path == "/save")
    );
}

#[test]
fn click_group_command_with_options() {
    let m = run("clickcli");
    let c = m
        .commands
        .iter()
        .find(|c| c.name == "export")
        .expect("export command");
    assert_eq!(c.args.len(), 3);
    assert!(
        c.args
            .iter()
            .any(|a| a.name == "format" && a.default.as_deref() == Some("\"csv\""))
    );
    assert!(c.args.iter().any(|a| a.name == "limit" && a.required));
    assert!(c.args.iter().any(|a| a.name == "path" && a.required));
}

#[test]
fn argparse_arguments_and_subparsers() {
    let m = run("argparsecli");
    let main = m
        .commands
        .iter()
        .find(|c| c.name == "tool")
        .expect("main command");
    assert_eq!(main.args.len(), 3);
    assert!(main.args.iter().any(|a| a.name == "source" && a.required));
    assert!(main.args.iter().any(|a| a.name == "dry_run" && !a.required));
    assert!(
        main.args
            .iter()
            .any(|a| a.name == "count" && a.required && a.ty.as_deref() == Some("int"))
    );
    assert!(m.commands.iter().any(|c| c.name == "sync"));
}

#[test]
fn typer_command_uses_function_parameters() {
    let m = run("typercli");
    let c = &m.commands[0];
    assert_eq!(c.name, "hello");
    assert!(c.args.iter().any(|a| a.name == "name" && a.required));
    assert!(c.args.iter().any(|a| a.name == "times" && !a.required));
}

#[test]
fn express_routes_skip_http_clients() {
    let m = run("express");
    assert_eq!(m.endpoints.len(), 3);
    let notes = m
        .endpoints
        .iter()
        .find(|e| e.path == "/users/:id/notes")
        .unwrap();
    assert_eq!(
        (notes.method.as_str(), notes.handler.as_deref()),
        ("POST", Some("createNote"))
    );
    assert_eq!(notes.params[0].name, "id");
    assert!(!m.endpoints.iter().any(|e| e.path == "/not-a-route"));
}

#[test]
fn commander_commands_and_options_in_source_order() {
    let m = run("commander");
    assert_eq!(m.commands.len(), 3);
    let main = m.commands.iter().find(|c| c.name == "main").unwrap();
    assert!(
        main.args
            .iter()
            .any(|a| a.name == "verbose" && a.ty.as_deref() == Some("bool"))
    );
    let build = m.commands.iter().find(|c| c.name == "build").unwrap();
    assert!(build.args.iter().any(|a| a.name == "src" && a.required));
    assert!(build.args.iter().any(|a| a.name == "out" && !a.required));
    assert!(build.args.iter().any(|a| a.name == "mode" && !a.required));
    assert!(build.args.iter().any(|a| a.name == "target" && a.required));
}

#[test]
fn typeorm_entity_columns_and_relation() {
    let m = run("typeorm");
    let a = ent(&m, "Account");
    assert_eq!(a.fields.len(), 3);
    assert!(field(a, "email").unique && !field(a, "label").required);
    assert_eq!(
        (m.relations[0].to.as_str(), m.relations[0].kind),
        ("Owner", RelationKind::ManyToOne)
    );
}

#[test]
fn prisma_models_optional_and_relation() {
    let m = run("prisma");
    assert_eq!(m.entities.len(), 2);
    let u = ent(&m, "User");
    assert_eq!(
        u.fields.len(),
        3,
        "the Post[] list is an inverse relation, not a field"
    );
    assert!(!field(u, "name").required && field(u, "email").unique);
    assert_eq!(m.relations.len(), 1);
    assert_eq!(
        (m.relations[0].from.as_str(), m.relations[0].to.as_str()),
        ("Post", "User")
    );
}

#[test]
fn laravel_routes_model_and_migration() {
    let m = run("laravel");
    assert_eq!(m.endpoints.len(), 7);
    assert!(
        m.endpoints
            .iter()
            .any(|e| e.path == "/orders" && e.handler.as_deref() == Some("OrderController@index"))
    );
    assert!(
        m.endpoints.iter().any(|e| e.path == "/orders/{order}/pay"
            && e.handler.as_deref() == Some("OrderController@pay"))
    );
    assert_eq!(
        m.endpoints
            .iter()
            .filter(|e| e.path.starts_with("/photos"))
            .count(),
        5
    );
    let order = ent(&m, "Order");
    assert_eq!(field(order, "total").ty.as_deref(), Some("decimal"));
    assert_eq!(field(order, "paid_at").ty.as_deref(), Some("datetime"));
    let table = ent(&m, "orders");
    assert!(!field(table, "note").required);
    assert!(table.fields.iter().any(|f| f.name == "created_at"));
    assert_eq!(m.relations.len(), 2);
}

#[test]
fn sql_table_env_example_and_requirements() {
    let m = run("sqlenv");
    let t = ent(&m, "accounts");
    assert!(field(t, "code").required && field(t, "code").unique);
    assert_eq!(field(t, "balance").default.as_deref(), Some("0"));
    assert_eq!(m.relations.len(), 1);
    assert_eq!(m.relations[0].to, "accounts");
    assert_eq!(m.config.len(), 4);
    let key = m.config.iter().find(|c| c.key == "API_KEY").unwrap();
    assert!(
        key.secret && key.default.is_none(),
        "secret values are never stored"
    );
    assert_eq!(
        m.config
            .iter()
            .find(|c| c.key == "APP_NAME")
            .unwrap()
            .default
            .as_deref(),
        Some("ledger")
    );
    assert_eq!(m.dependencies.len(), 2);
    assert!(m.repo.stack.contains(&"django".to_string()));
}

#[test]
fn result_is_stable_across_runs() {
    let a = serde_json::to_string(&run("django")).unwrap();
    let b = serde_json::to_string(&run("django")).unwrap();
    assert_eq!(a, b);
}
