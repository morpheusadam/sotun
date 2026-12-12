//! Sotun Fusion (docs/fusion/DESIGN.md): turn a foreign repository into facts and keep them.
//!
//! This crate reads files only; it never runs repository code.

pub mod analyze;
pub mod map;
pub mod store;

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
