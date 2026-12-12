//! F2 gate: the capability map round-trips through its JSON Schema and through fusion.db.

use std::path::PathBuf;

use serde_json::{Value, json};
use sotun_fusion::map::*;
use sotun_fusion::{CapabilityMap, Store};

const SCHEMA: &str = include_str!("../../../schemas/fusion-capability-map.schema.json");

fn src(line: u32) -> Source {
    Source {
        file: "app/models.py".into(),
        line,
    }
}

fn id(kind: &str, name: &str) -> String {
    item_id(kind, "app/models.py", name)
}

/// Every list filled, every enum variant used.
fn full_map() -> CapabilityMap {
    let mut m = CapabilityMap::new("books");
    m.repo.url = Some("https://example.test/books".into());
    m.repo.revision = Some("abc123".into());
    m.repo.licence = Some("MIT".into());
    m.repo.licence_class = LicenceClass::Permissive;
    m.repo.languages = vec!["python".into()];
    m.repo.stack = vec!["django".into()];
    m.entities.push(Entity {
        id: id("entity", "Invoice"),
        source: src(3),
        name: "Invoice".into(),
        fields: vec![Field {
            name: "total".into(),
            ty: Some("decimal".into()),
            source_type: "DecimalField".into(),
            required: true,
            unique: false,
            default: Some("0".into()),
        }],
    });
    for kind in [
        RelationKind::ManyToOne,
        RelationKind::OneToOne,
        RelationKind::ManyToMany,
    ] {
        m.relations.push(Relation {
            id: id("relation", "Invoice.customer"),
            source: src(5),
            from: "Invoice".into(),
            to: "Customer".into(),
            kind,
            field: "customer".into(),
        });
    }
    let arg = Arg {
        name: "id".into(),
        ty: Some("int".into()),
        required: true,
        default: None,
    };
    m.endpoints.push(Endpoint {
        id: id("endpoint", "GET /invoices/{id}"),
        source: src(9),
        method: "GET".into(),
        path: "/invoices/{id}".into(),
        handler: Some("get_invoice".into()),
        params: vec![arg.clone()],
        auth: Some("login".into()),
        entity: Some("Invoice".into()),
    });
    m.functions.push(Function {
        id: id("function", "post"),
        source: src(20),
        name: "post".into(),
        signature: "post(invoice)".into(),
        doc: None,
        entities: vec!["Invoice".into()],
    });
    m.commands.push(Command {
        id: id("command", "export"),
        source: src(30),
        name: "export".into(),
        args: vec![arg],
    });
    m.config.push(ConfigKey {
        id: id("config", "API_KEY"),
        source: src(40),
        key: "API_KEY".into(),
        default: Some("not-a-real-secret".into()),
        secret: true,
    });
    for kind in [
        ScreenKind::List,
        ScreenKind::Form,
        ScreenKind::Detail,
        ScreenKind::Dashboard,
    ] {
        m.screens.push(Screen {
            id: id("screen", "invoices"),
            source: src(50),
            name: "invoices".into(),
            route: Some("/invoices".into()),
            kind,
            entity: None,
        });
    }
    m.dependencies.push(Dependency {
        id: id("dependency", "django"),
        source: src(1),
        name: "django".into(),
        version: Some("5.0".into()),
        ecosystem: "pypi".into(),
    });
    m
}

fn validator() -> jsonschema::Validator {
    jsonschema::validator_for(&serde_json::from_str(SCHEMA).unwrap()).unwrap()
}

fn temp_db() -> PathBuf {
    std::env::temp_dir()
        .join(format!("sotun-fusion-{}", uuid::Uuid::new_v4()))
        .join("fusion.db")
}

#[test]
fn a_redacted_map_round_trips_and_matches_the_schema() {
    let mut map = full_map();
    map.redact();
    let json = serde_json::to_value(&map).unwrap();
    let v = validator();
    let errors: Vec<String> = v.iter_errors(&json).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(serde_json::from_value::<CapabilityMap>(json).unwrap(), map);

    let empty = serde_json::to_value(CapabilityMap::new("x")).unwrap();
    assert!(v.is_valid(&empty));
}

#[test]
fn the_schema_and_the_types_reject_the_same_mistakes() {
    let v = validator();
    let good = serde_json::to_value(CapabilityMap::new("x")).unwrap();

    let mut unknown = good.clone();
    unknown["extra"] = json!(1);
    let mut missing = good.clone();
    missing.as_object_mut().unwrap().remove("entities");
    for bad in [unknown, missing] {
        assert!(!v.is_valid(&bad), "{bad}");
        assert!(serde_json::from_value::<CapabilityMap>(bad).is_err());
    }

    // A secret with a value only the schema can refuse; `redact` is what keeps it out.
    let leaked: Value = serde_json::to_value(full_map()).unwrap();
    assert!(!v.is_valid(&leaked));
}

#[tokio::test]
async fn the_store_keeps_a_map_once_and_never_a_secret() {
    let db = temp_db();
    let map = full_map();
    let store = Store::open(&db).await.unwrap();
    let repo = store
        .upsert_repo(&map.repo, db.parent().unwrap())
        .await
        .unwrap();
    let first = store.save_map(repo, &map).await.unwrap();
    let again = store.save_map(repo, &map).await.unwrap();
    assert!(first.created && !again.created);
    assert_eq!((first.id, &first.hash), (again.id, &again.hash));

    // Reopening runs the migrations again without harm and keeps the rows.
    let store = Store::open(&db).await.unwrap();
    let mut expected = map;
    expected.redact();
    assert_eq!(store.load_map(first.id).await.unwrap(), expected);
    let rows = store.counts().await.unwrap();
    assert_eq!((rows["repo"], rows["map"]), (1, 1));
    assert_eq!(store.load_map(999).await.unwrap_err().status, 404);
    std::fs::remove_dir_all(db.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn analyze_an_empty_repo_records_it_with_zero_counts() {
    let db = temp_db();
    let repo = db.parent().unwrap().join("books");
    std::fs::create_dir_all(&repo).unwrap();
    let out = sotun_fusion::analyze(&db, &repo).await.unwrap();
    assert_eq!(out["repo"], "books");
    assert_eq!(out["analyzed"], true);
    assert_eq!(out["counts"]["entities"], 0);
    let rows = sotun_fusion::init(&db).await.unwrap()["rows"].clone();
    assert_eq!((&rows["run"], &rows["metric"]), (&json!(1), &json!(1)));

    let missing = sotun_fusion::analyze(&db, &repo.join("nope")).await;
    assert_eq!(missing.unwrap_err().code, "fusion.not_a_directory");
    std::fs::remove_dir_all(db.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn analyze_a_fixture_repo_stores_the_map_and_counts() {
    let db = temp_db();
    let repo = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/django");
    let out = sotun_fusion::analyze(&db, &repo).await.unwrap();
    assert_eq!(out["counts"]["entities"], 2);
    assert_eq!(out["counts"]["endpoints"], 2);
    let store = Store::open(&db).await.unwrap();
    let map = store
        .load_map(out["map_id"].as_i64().unwrap())
        .await
        .unwrap();
    assert_eq!(map.entities.len(), 2);
    std::fs::remove_dir_all(db.parent().unwrap()).unwrap();
}
