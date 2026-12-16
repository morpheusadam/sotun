//! Sotun Fusion (docs/fusion/DESIGN.md): turn a foreign repository into facts and keep them.
//!
//! This crate reads files only; it never runs repository code.

pub mod analyze;
pub mod detect;
pub mod map;
pub mod runner;
pub mod store;
pub mod vocab;

use std::path::Path;
use std::time::Instant;

use serde_json::{Value, json};
use sotun_types::{Error, Result};

pub use map::CapabilityMap;
pub use store::Store;

/// Create `fusion.db` (or upgrade it) and report what it holds.
pub async fn init(db: &Path) -> Result<Value> {
    let store = Store::open(db).await?;
    Ok(json!({ "db": db, "rows": store.counts().await? }))
}

/// Map a repository folder with the analyzers and store the map.
pub async fn analyze(db: &Path, path: &Path) -> Result<Value> {
    let started = Instant::now();
    let root = path
        .canonicalize()
        .ok()
        .filter(|p| p.is_dir())
        .ok_or_else(|| {
            Error::bad_request("fusion.not_a_directory")
                .detail(format!("{} is not a folder", path.display()))
        })?;
    let name = root
        .file_name()
        .map_or_else(|| "repo".into(), |n| n.to_string_lossy().into_owned());
    let (map, stats) = analyze::analyze_repo(&root, &name);

    let store = Store::open(db).await?;
    let repo_id = store.upsert_repo(&map.repo, &root).await?;
    let run_id = store.start_run(repo_id).await?;
    let saved = store.save_map(repo_id, &map).await?;
    let millis = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let counts = json!({
        "entities": map.entities.len(),
        "relations": map.relations.len(),
        "endpoints": map.endpoints.len(),
        "commands": map.commands.len(),
        "config": map.config.len(),
        "dependencies": map.dependencies.len(),
    });
    store
        .add_metric(run_id, "analyze", millis, &counts.to_string())
        .await?;
    store.finish_run(run_id, "ok").await?;

    Ok(json!({
        "repo": map.repo.name,
        "repo_id": repo_id,
        "map_id": saved.id,
        "hash": saved.hash,
        "new_map": saved.created,
        "analyzed": true,
        "files": stats.files,
        "languages": map.repo.languages,
        "stack": map.repo.stack,
        "counts": counts,
        "millis": millis,
    }))
}

fn repo_root(path: &Path) -> Result<std::path::PathBuf> {
    path.canonicalize()
        .ok()
        .filter(|p| p.is_dir())
        .ok_or_else(|| {
            Error::bad_request("fusion.not_a_directory")
                .detail(format!("{} is not a folder", path.display()))
        })
}

/// Which stacks a repository uses and whether this machine can run them.
pub fn detect_stack(path: &Path) -> Result<Value> {
    let root = repo_root(path)?;
    Ok(json!({ "repo": root, "stacks": detect::detect(&root) }))
}

/// Copy the repository into the sandbox and build its environment; the time goes to fusion.db.
pub async fn prepare(db: &Path, path: &Path) -> Result<Value> {
    let root = repo_root(path)?;
    let sandbox = runner::sandbox_root(db);
    let (store, repo_id) = open_repo(db, &root).await?;
    let run_id = store.start_run(repo_id).await?;
    let prepared = runner::prepare(&root, &sandbox)?;
    store
        .add_metric(
            run_id,
            "prepare",
            prepared.millis,
            &json!({ "ok": prepared.ok }).to_string(),
        )
        .await?;
    store
        .finish_run(run_id, if prepared.ok { "ok" } else { "failed" })
        .await?;
    Ok(json!(prepared))
}

/// Run a command inside the repository sandbox with limits; the result goes to fusion.db.
pub async fn run(
    db: &Path,
    path: &Path,
    argv: &[String],
    limits: &runner::Limits,
) -> Result<Value> {
    let root = repo_root(path)?;
    let sandbox = runner::sandbox_root(db);
    let (store, repo_id) = open_repo(db, &root).await?;
    let run_id = store.start_run(repo_id).await?;
    let report = runner::run(&root, &sandbox, argv, limits)?;
    let note = json!({ "cmd": argv, "exit": report.exit, "timed_out": report.timed_out });
    store
        .add_metric(run_id, "run", report.millis, &note.to_string())
        .await?;
    store
        .finish_run(
            run_id,
            if report.exit == Some(0) {
                "ok"
            } else {
                "failed"
            },
        )
        .await?;
    Ok(json!(report))
}

async fn open_repo(db: &Path, root: &Path) -> Result<(Store, i64)> {
    let name = root
        .file_name()
        .map_or_else(|| "repo".into(), |n| n.to_string_lossy().into_owned());
    let store = Store::open(db).await?;
    let repo_id = store.ensure_repo(&name, root).await?;
    Ok((store, repo_id))
}

// ---------------------------------------------------------------------------------------------
// F5: vocabulary and mapper

/// Where the live vocabulary packs are kept: `SOTUN_FUSION_PACKS`, else `packs/` next to fusion.db.
#[must_use]
pub fn packs_dir(db: &Path) -> std::path::PathBuf {
    std::env::var_os("SOTUN_FUSION_PACKS")
        .filter(|v| !v.is_empty())
        .map_or_else(
            || db.parent().unwrap_or(Path::new(".")).join("packs"),
            std::path::PathBuf::from,
        )
}

fn percent(ratio: f64) -> u32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let p = (ratio * 100.0).round() as u32;
    p
}

/// Analyze a repository, then map its entities onto the domain vocabulary. Entities the
/// vocabulary cannot place become proposals; approving one teaches the vocabulary.
pub async fn map_repo(
    db: &Path,
    packs: Option<&Path>,
    path: &Path,
    domain: Option<&str>,
) -> Result<Value> {
    let started = Instant::now();
    let analyzed = analyze(db, path).await?;
    let map_id = analyzed["map_id"].as_i64().unwrap_or_default();
    let repo_id = analyzed["repo_id"].as_i64().unwrap_or_default();
    let store = Store::open(db).await?;
    let map = store.load_map(map_id).await?;
    let dir = packs.map_or_else(|| packs_dir(db), Path::to_path_buf);
    let vocab = vocab::Vocab::load(&dir)?;
    let ids = store.sync_vocab(&vocab).await?;
    let mut outcome = vocab::map_entities(&vocab, &map, domain);
    let rejected = store.rejected_items(map_id).await?;
    outcome.mapped.retain(|m| !rejected.contains(&m.item_id));
    outcome.proposals.retain(|p| !rejected.contains(&p.item_id));
    store.save_outcome(map_id, &outcome, &ids).await?;

    let millis = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let run_id = store.start_run(repo_id).await?;
    let note = json!({
        "entities": map.entities.len(),
        "mapped": outcome.mapped.len(),
        "proposals": outcome.proposals.len(),
    });
    store
        .add_metric(run_id, "map", millis, &note.to_string())
        .await?;
    store.finish_run(run_id, "ok").await?;
    Ok(json!({
        "repo": map.repo.name,
        "map_id": map_id,
        "entities": map.entities.len(),
        "mapped_percent": percent(outcome.mapped_ratio()),
        "mapped": outcome.mapped,
        "proposals": outcome.proposals,
        "packs": dir,
        "millis": millis,
    }))
}

fn entity_of<'a>(map: &'a CapabilityMap, name: &str) -> Result<&'a map::Entity> {
    map.entities
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| {
            Error::not_found("fusion.entity_not_found")
                .detail(format!("map has no entity called {name}"))
        })
}

/// Approve the mapping of one entity. `concept` overrides the guess; `create` adds the concept
/// to `domain` when it does not exist. The entity name becomes a synonym in the pack file.
pub async fn vocab_approve(
    db: &Path,
    packs: Option<&Path>,
    map_id: i64,
    entity: &str,
    concept: Option<&str>,
    domain: Option<&str>,
    create: bool,
) -> Result<Value> {
    let store = Store::open(db).await?;
    let map = store.load_map(map_id).await?;
    let ent = entity_of(&map, entity)?;
    let dir = packs.map_or_else(|| packs_dir(db), Path::to_path_buf);
    let mut vocab = vocab::Vocab::load(&dir)?;
    let (dom, name) = match concept {
        Some(name) => match vocab.domain_of(domain, name) {
            Some(found) => found,
            None if create => {
                let d = domain.ok_or_else(|| {
                    Error::bad_request("fusion.domain_needed")
                        .detail("a new concept needs --domain")
                })?;
                vocab.add_concept(d, name, "")?;
                (d.to_string(), name.to_string())
            }
            None => {
                return Err(Error::not_found("fusion.concept_not_found")
                    .detail(format!("no concept {name}; add --create --domain <d>")));
            }
        },
        None => store.open_guess(map_id, &ent.id).await?.ok_or_else(|| {
            Error::bad_request("fusion.no_guess")
                .detail("nothing is proposed for it; name a concept with --concept")
        })?,
    };
    let term = vocab::tokens(&ent.name).join(" ");
    let alias_added = vocab.add_alias(Some(&dom), &name, &term)?;
    let ids = store.sync_vocab(&vocab).await?;
    let cid = ids
        .get(&(dom.clone(), name.clone()))
        .copied()
        .ok_or_else(Error::internal)?;
    store.approve_item(map_id, &ent.id, cid).await?;
    Ok(json!({
        "entity": ent.name,
        "concept": name,
        "domain": dom,
        "alias_added": alias_added,
        "concepts": vocab.concept_count(),
        "packs": dir,
    }))
}

/// Reject the open guesses for one entity; a re-map keeps it unmapped.
pub async fn vocab_reject(db: &Path, map_id: i64, entity: &str) -> Result<Value> {
    let store = Store::open(db).await?;
    let map = store.load_map(map_id).await?;
    let ent = entity_of(&map, entity)?;
    let n = store.reject_item(map_id, &ent.id).await?;
    Ok(json!({ "entity": ent.name, "rejected": n }))
}

/// The packs and how many concepts and synonyms they hold.
pub fn vocab_list(db: &Path, packs: Option<&Path>) -> Result<Value> {
    let dir = packs.map_or_else(|| packs_dir(db), Path::to_path_buf);
    let vocab = vocab::Vocab::load(&dir)?;
    let mut out = vocab::summary(&vocab);
    out["dir"] = json!(dir);
    Ok(out)
}
