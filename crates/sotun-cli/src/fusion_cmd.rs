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
    /// Map a repository's entities onto the domain vocabulary (analyzes it first).
    Map {
        path: PathBuf,
        /// Only use this domain pack (accounting, gold, trading, ...).
        #[arg(long)]
        domain: Option<String>,
        /// Folder of the vocabulary packs. Default: `packs/` next to fusion.db.
        #[arg(long, env = "SOTUN_FUSION_PACKS")]
        packs: Option<PathBuf>,
    },
    /// The domain vocabulary: list it, approve or reject a mapping so it grows.
    Vocab {
        #[command(subcommand)]
        cmd: VocabCmd,
        /// Folder of the vocabulary packs. Default: `packs/` next to fusion.db.
        #[arg(long, env = "SOTUN_FUSION_PACKS", global = true)]
        packs: Option<PathBuf>,
    },
    /// Detect the stacks of a repository (python, node, php, go, docker) and what can run here.
    Detect { path: PathBuf },
    /// Copy a repository into the sandbox and build its environment (uv / pnpm).
    Prepare { path: PathBuf },
    /// Run a command in the repository sandbox: `sotun fusion run <repo> -- <cmd> [args]`.
    Run {
        path: PathBuf,
        /// Seconds before the command is stopped.
        #[arg(long, default_value_t = 120)]
        timeout: u64,
        /// Data-segment limit in MiB (0 = none).
        #[arg(long, default_value_t = 4096)]
        memory_mb: u64,
        /// Keep the host network (default: none).
        #[arg(long)]
        net: bool,
        /// Set fake provider keys so LLM repos start without a paid service.
        #[arg(long)]
        fake_provider: bool,
        /// `host:port/path` to poll after start; records the HTTP answer (needs --net).
        #[arg(long)]
        probe: Option<String>,
        #[arg(last = true, required = true)]
        cmd: Vec<String>,
    },
}

#[derive(Subcommand)]
pub enum VocabCmd {
    /// Show the packs, their concepts and synonym counts.
    List,
    /// Approve an entity's mapping: its name becomes a synonym in the pack file.
    Approve {
        map_id: i64,
        entity: String,
        /// The concept it means (default: the proposed one).
        #[arg(long)]
        concept: Option<String>,
        /// Pack to look in, or to add a new concept to.
        #[arg(long)]
        domain: Option<String>,
        /// Add the concept when it does not exist yet (needs --domain).
        #[arg(long)]
        create: bool,
    },
    /// Reject the guesses for an entity; later maps leave it unmapped.
    Reject { map_id: i64, entity: String },
}

pub async fn run(db: Option<PathBuf>, cmd: FusionCmd) -> Result<serde_json::Value> {
    let db = db.map_or_else(default_db, Ok)?;
    match cmd {
        FusionCmd::Init => sotun_fusion::init(&db).await,
        FusionCmd::Analyze { path } => sotun_fusion::analyze(&db, &path).await,
        FusionCmd::Map {
            path,
            domain,
            packs,
        } => sotun_fusion::map_repo(&db, packs.as_deref(), &path, domain.as_deref()).await,
        FusionCmd::Vocab { cmd, packs } => match cmd {
            VocabCmd::List => sotun_fusion::vocab_list(&db, packs.as_deref()),
            VocabCmd::Approve {
                map_id,
                entity,
                concept,
                domain,
                create,
            } => {
                sotun_fusion::vocab_approve(
                    &db,
                    packs.as_deref(),
                    map_id,
                    &entity,
                    concept.as_deref(),
                    domain.as_deref(),
                    create,
                )
                .await
            }
            VocabCmd::Reject { map_id, entity } => {
                sotun_fusion::vocab_reject(&db, map_id, &entity).await
            }
        },
        FusionCmd::Detect { path } => sotun_fusion::detect_stack(&path),
        FusionCmd::Prepare { path } => sotun_fusion::prepare(&db, &path).await,
        FusionCmd::Run {
            path,
            timeout,
            memory_mb,
            net,
            fake_provider,
            probe,
            cmd,
        } => {
            let limits = sotun_fusion::runner::Limits {
                timeout_secs: timeout,
                memory_mb,
                net,
                fake_provider,
                probe,
                ..Default::default()
            };
            sotun_fusion::run(&db, &path, &cmd, &limits).await
        }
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
