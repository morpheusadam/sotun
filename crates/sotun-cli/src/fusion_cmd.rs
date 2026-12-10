//! `sotun fusion ...`: map foreign repositories (docs/fusion/DESIGN.md). Local only: the commands
//! take paths on this machine.

use std::path::PathBuf;

use clap::Subcommand;
use sotun_types::{Error, Result};

#[derive(Subcommand)]
pub enum FusionCmd {
    /// Create fusion.db (or upgrade it) and show its row counts.
    Init,
    /// Map a repository folder into fusion.db (analyzers not implemented yet: records the repo).
    Analyze { path: PathBuf },
}

pub async fn run(db: Option<PathBuf>, cmd: FusionCmd) -> Result<serde_json::Value> {
    let db = db.map_or_else(default_db, Ok)?;
    match cmd {
        FusionCmd::Init => sotun_fusion::init(&db).await,
        FusionCmd::Analyze { path } => sotun_fusion::analyze(&db, &path).await,
    }
}

/// `~/.local/share/sotun/fusion.db` (or under `XDG_DATA_HOME`): one file for all projects.
fn default_db() -> Result<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let data = var("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or_else(|| {
            Error::bad_request("fusion.no_db_path").detail("set SOTUN_FUSION_DB or pass --db")
        })?;
    Ok(data.join("sotun/fusion.db"))
}
