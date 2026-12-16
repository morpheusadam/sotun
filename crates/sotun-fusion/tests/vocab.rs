//! F5 gate: tokenising, mapping, confidence, proposals, and a vocabulary that grows on approval.

use std::path::{Path, PathBuf};

use sotun_fusion::map::{CapabilityMap, Entity, Field, Source};
use sotun_fusion::vocab::{MAPPED_AT, Vocab, map_entities, tokens};

fn field(name: &str) -> Field {
    Field {
        name: name.into(),
        ty: None,
        source_type: String::new(),
        required: false,
        unique: false,
        default: None,
    }
}

fn entity(name: &str, fields: &[&str]) -> Entity {
    Entity {
        id: format!("entity:{name}"),
        source: Source {
            file: "models.py".into(),
            line: 1,
        },
        name: name.into(),
        fields: fields.iter().map(|f| field(f)).collect(),
    }
}

fn map_of(entities: Vec<Entity>) -> CapabilityMap {
    let mut m = CapabilityMap::new("sample");
    m.entities = entities;
    m
}

fn temp_dir() -> PathBuf {
    std::env::temp_dir().join(format!("sotun-vocab-{}", uuid::Uuid::new_v4()))
}

#[test]
fn tokens_split_words_drop_noise_and_plurals() {
    assert_eq!(tokens("TaxRates"), ["rate", "tax"]);
    assert_eq!(tokens("LegView"), ["leg"]);
    assert_eq!(tokens("AbstractSaleLine"), ["line", "sale"]);
    assert_eq!(tokens("invoice_items"), ["invoice", "item"]);
    assert_eq!(tokens("HTTPServer"), ["http", "server"]);
    assert_eq!(tokens("Companies"), ["company"]);
    assert_eq!(tokens("Address"), ["address"]);
    // Persian: Arabic ye is folded, the plural word is dropped.
    assert_eq!(tokens("فاکتور ها"), tokens("فاکتور"));
    assert_eq!(tokens("سرفصل\u{200c}ها"), ["سرفصل"]);
}

#[test]
fn names_synonyms_and_persian_words_map_with_high_confidence() {
    let m = map_of(vec![
        entity("Invoice", &[]),
        entity("Client", &["name", "email"]),
        entity("Vendor", &[]),
        entity("Karat", &[]),
        entity("Order", &[]),
        entity("فاکتور", &[]),
        entity("Invoices", &[]),
    ]);
    let out = map_entities(&Vocab::embedded(), &m, None);
    let get = |e: &str| out.mapped.iter().find(|x| x.entity == e).unwrap();
    assert_eq!(get("Invoice").concept, "Invoice");
    assert!((get("Invoice").confidence - 1.0).abs() < 1e-9);
    assert_eq!(
        (
            get("Client").concept.as_str(),
            get("Client").domain.as_str()
        ),
        ("Customer", "accounting")
    );
    assert_eq!(get("Vendor").concept, "Supplier");
    assert_eq!(
        (get("Karat").concept.as_str(), get("Karat").domain.as_str()),
        ("Karat", "gold")
    );
    assert_eq!(get("Order").domain, "trading");
    assert_eq!(get("فاکتور").concept, "Invoice");
    assert_eq!(get("Invoices").concept, "Invoice");
    // A synonym is a little weaker than the concept name.
    assert!(get("Client").confidence < get("Invoice").confidence + 1e-9);
    assert!(out.proposals.is_empty());
}

#[test]
fn unknown_entities_become_proposals_and_domain_filter_limits_packs() {
    let m = map_of(vec![entity("Spaceship", &[]), entity("Invoice", &[])]);
    let out = map_entities(&Vocab::embedded(), &m, None);
    assert_eq!(out.proposals.len(), 1);
    assert_eq!(out.proposals[0].entity, "Spaceship");
    assert!(out.proposals[0].suggested.is_none());
    assert!((out.mapped_ratio() - 0.5).abs() < 1e-9);

    let only_gold = map_entities(&Vocab::embedded(), &m, Some("gold"));
    assert!(only_gold.mapped.is_empty());
}

#[test]
fn typical_fields_and_relations_lift_a_borderline_entity() {
    // "Tax Line" alone is a weak guess; its typical fields push it over the line.
    let weak = map_of(vec![entity("PaymentLog", &[])]);
    let strong = map_of(vec![entity(
        "PaymentLog",
        &["amount", "date_paid", "reference"],
    )]);
    let v = Vocab::embedded();
    let a = map_entities(&v, &weak, None);
    let b = map_entities(&v, &strong, None);
    assert_eq!(a.mapped.len(), 0);
    let sa = a.proposals[0].suggested.as_ref().unwrap().confidence;
    let sb = b
        .mapped
        .first()
        .map(|m| m.confidence)
        .or_else(|| b.proposals[0].suggested.as_ref().map(|c| c.confidence))
        .unwrap();
    assert!(sb > sa, "fields must raise the confidence ({sb} vs {sa})");
    assert!(
        sb >= MAPPED_AT,
        "three typical fields reach the mapped line"
    );
    let fields = &b.mapped[0].fields;
    assert_eq!(fields.len(), 3);
}

#[test]
fn approval_writes_the_pack_file_and_the_next_map_uses_it() {
    let dir = temp_dir();
    let mut v = Vocab::load(&dir).unwrap();
    // Seeds were copied in.
    for f in ["accounting", "gold", "trading"] {
        assert!(dir.join(format!("{f}.json")).exists());
    }
    let m = map_of(vec![entity("RechnungPosten", &[])]);
    assert_eq!(map_entities(&v, &m, None).proposals.len(), 1);

    assert!(
        v.add_alias(Some("accounting"), "InvoiceLine", "RechnungPosten")
            .unwrap()
    );
    // The same term again changes nothing.
    assert!(
        !v.add_alias(Some("accounting"), "InvoiceLine", "Rechnung Posten")
            .unwrap()
    );
    let text = std::fs::read_to_string(dir.join("accounting.json")).unwrap();
    assert!(text.contains("posten rechnung"));

    // A fresh load (another process, another repo) sees it.
    let again = Vocab::load(&dir).unwrap();
    let out = map_entities(&again, &m, None);
    assert_eq!(out.mapped[0].concept, "InvoiceLine");

    // A brand new concept in a brand new domain.
    let mut v = again;
    v.add_concept("fitness", "Workout", "A training session")
        .unwrap();
    assert!(v.add_alias(None, "Workout", "Training").unwrap());
    assert!(dir.join("fitness.json").exists());
    let m2 = map_of(vec![entity("Trainings", &[])]);
    let out = map_entities(&Vocab::load(&dir).unwrap(), &m2, None);
    assert_eq!(out.mapped[0].concept, "Workout");
    assert_eq!(
        v.add_concept("Bad Domain", "X", "").unwrap_err().status,
        400
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn map_repo_and_vocab_approve_round_trip_through_fusion_db() {
    let base = temp_dir();
    let db = base.join("fusion.db");
    let packs = base.join("packs");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/django");

    let out = sotun_fusion::map_repo(&db, Some(&packs), &repo, None)
        .await
        .unwrap();
    let map_id = out["map_id"].as_i64().unwrap();
    let entities = out["entities"].as_u64().unwrap();
    assert!(entities > 0);
    let proposals = out["proposals"].as_array().unwrap().clone();
    let store = sotun_fusion::Store::open(&db).await.unwrap();
    let rows = store.counts().await.unwrap();
    assert!(rows["concept"] >= 20 && rows["alias"] > 50, "{rows:?}");
    assert_eq!(
        rows["mapping"] + rows["proposal"],
        i64::try_from(entities).unwrap()
    );

    // Same map again is idempotent.
    let again = sotun_fusion::map_repo(&db, Some(&packs), &repo, None)
        .await
        .unwrap();
    assert_eq!(again["map_id"], out["map_id"]);
    let rows2 = store.counts().await.unwrap();
    assert_eq!(
        rows["mapping"] + rows["proposal"],
        rows2["mapping"] + rows2["proposal"]
    );

    if let Some(p) = proposals.first() {
        let name = p["entity"].as_str().unwrap();
        // Rejected items stay out of later maps.
        sotun_fusion::vocab_reject(&db, map_id, name).await.unwrap();
        let after = sotun_fusion::map_repo(&db, Some(&packs), &repo, None)
            .await
            .unwrap();
        assert!(
            after["proposals"]
                .as_array()
                .unwrap()
                .iter()
                .all(|x| x["entity"] != name)
        );
        // Approving teaches the pack.
        let done = sotun_fusion::vocab_approve(
            &db,
            Some(&packs),
            map_id,
            name,
            Some("Gadget"),
            Some("hardware"),
            true,
        )
        .await
        .unwrap();
        assert_eq!(done["alias_added"], true);
        assert!(packs.join("hardware.json").exists());
        let again = sotun_fusion::map_repo(&db, Some(&packs), &repo, None)
            .await
            .unwrap();
        assert!(
            again["mapped"]
                .as_array()
                .unwrap()
                .iter()
                .any(|x| x["entity"] == name && x["concept"] == "Gadget")
        );
    }
    // Unknown concept without --create is a 404; a missing entity too.
    let err = sotun_fusion::vocab_approve(&db, Some(&packs), map_id, "Nope", None, None, false)
        .await
        .unwrap_err();
    assert_eq!(err.status, 404);
    std::fs::remove_dir_all(&base).unwrap();
}

/// F5 gate: accounting sample A (django-hordak) maps at least 70% of its entities. Skipped where
/// the sample clones are not present.
#[tokio::test]
async fn accounting_sample_a_maps_at_least_70_percent() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let repo = Path::new(&home).join("server/fusion-samples/django-hordak");
    if !repo.is_dir() {
        eprintln!("skipped: no sample clone");
        return;
    }
    let base = temp_dir();
    let out = sotun_fusion::map_repo(
        &base.join("fusion.db"),
        Some(&base.join("packs")),
        &repo,
        None,
    )
    .await
    .unwrap();
    let pct = out["mapped_percent"].as_u64().unwrap();
    assert!(pct >= 70, "mapped only {pct}%");
    std::fs::remove_dir_all(&base).unwrap();
}
