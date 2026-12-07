//! `sotun`: the CLI door. Every command prints JSON on stdout when `--json` is given (agents),
//! otherwise short human text. Errors are the problem JSON on stderr, exit code 1.

use std::path::PathBuf;

mod apps_cmd;

use clap::{Parser, Subcommand};
use serde_json::json;
use sotun_core::Config;
use sotun_kernel::Ctx;
use sotun_types::{Door, Error, Principal, Result};

#[derive(Parser)]
#[command(name = "sotun", version, about = "Sotun: agent-first, model-driven business app engine")]
struct Cli {
    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the HTTP server (reads SOTUN_* env / .env).
    Serve,
    /// Apply platform migrations, then app tables (SOTUN_OWNER_DATABASE_URL).
    Migrate {
        /// Only this workspace (uuid); also creates its schema when missing. Default: every workspace that has one.
        #[arg(long)]
        tenant: Option<String>,
        /// Also run drops (tables, columns, constraints). Without it they stay in the plan, unexecuted.
        #[arg(long)]
        allow_destructive: bool,
        /// Skip the app part.
        #[arg(long)]
        platform_only: bool,
    },
    /// Check config, database reachability and loaded apps.
    Doctor,
    /// List kernel capabilities (all doors).
    Caps,
    /// Call a capability as the local operator: `sotun call sotun.system.ping '{}'`.
    Call { id: String, #[arg(default_value = "{}")] input: String },
    /// Validate app definitions in SOTUN_APPS_DIR (or the given folder).
    Validate { dir: Option<PathBuf> },
    /// Scaffold a new app folder in SOTUN_APPS_DIR.
    New {
        app: String,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Generate code/artifacts from definitions: openapi, client, docs (M3/M5).
    Gen { what: String },
    /// Print the DDL for app definitions: per workspace against the database, or `--fresh` for a new one.
    Plan {
        #[arg(long)]
        tenant: Option<String>,
        #[arg(long)]
        fresh: bool,
    },
    /// Run the MCP server on stdio (M3).
    Mcp {
        #[arg(long)]
        tenant: Option<String>,
    },
}

fn init_logs() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn,tower_http=info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).try_init();
}

#[tokio::main]
async fn main() {
    init_logs();
    let cli = Cli::parse();
    let json_out = cli.json;
    match run(cli, json_out).await {
        Ok(v) => {
            if json_out {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            } else if let Some(s) = v.as_str() {
                println!("{s}");
            } else if !v.is_null() {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            }
        }
        Err(e) => {
            eprintln!("{}", serde_json::to_string_pretty(&e).unwrap_or_else(|_| e.to_string()));
            std::process::exit(1);
        }
    }
}

fn later(m: &str) -> Result<serde_json::Value> {
    Err(Error::not_implemented().detail(format!("arrives in {m}")))
}

async fn run(cli: Cli, json_out: bool) -> Result<serde_json::Value> {
    match cli.cmd {
        Cmd::Serve => {
            sotun_server::serve(Config::from_env()?).await?;
            Ok(serde_json::Value::Null)
        }
        Cmd::Migrate { tenant, allow_destructive, platform_only } => {
            let cfg = Config::from_env()?;
            let pool = sotun_db::connect(&cfg.owner_database_url, 2).await?;
            sotun_db::migrate(&pool).await?;
            if platform_only {
                return Ok(json!("migrations applied"));
            }
            let apps = apps_cmd::migrate(tenant.as_deref(), allow_destructive).await?;
            Ok(json!({ "platform": "migrations applied", "apps": apps }))
        }
        Cmd::Doctor => {
            let cfg = Config::from_env()?;
            let db = match sotun_db::connect(&cfg.database_url, 1).await {
                Ok(p) => sotun_db::ping(&p).await.map(|_| "ok".to_string()).unwrap_or_else(|e| e.to_string()),
                Err(e) => e.to_string(),
            };
            let apps = sotun_server::load_apps(&cfg.apps_dir).map(|(a, _)| a.into_iter().map(|a| a.app).collect::<Vec<_>>());
            Ok(json!({ "bind": cfg.bind.to_string(), "env": format!("{:?}", cfg.env), "database": db, "apps_dir": cfg.apps_dir, "apps": apps.map_err(|e| serde_json::to_value(e).unwrap_or_default()) .unwrap_or_else(|e| vec![e.to_string()]) }))
        }
        Cmd::Caps | Cmd::Call { .. } => {
            let cfg = Config::from_env()?;
            let pool = sotun_db::connect(&cfg.database_url, 2).await?;
            let kernel = sotun_server::build_kernel(&cfg, &pool)?;
            if let Cmd::Call { id, input } = cli.cmd {
                let input: serde_json::Value = serde_json::from_str(&input).map_err(|e| Error::bad_request("cli.invalid_json").detail(e.to_string()))?;
                let operator = Principal { operator: true, ..Principal::anonymous() };
                return kernel.execute(Ctx::new(&kernel, operator, Door::Cli), &id, input).await;
            }
            Ok(serde_json::to_value(kernel.capabilities(Door::Internal)).unwrap_or_default())
        }
        Cmd::Validate { dir } => {
            let dir = match dir {
                Some(d) => d,
                None => Config::from_env().map(|c| c.apps_dir).unwrap_or_else(|_| PathBuf::from("apps")),
            };
            let (apps, _) = if dir.join("app.yaml").is_file() {
                let app = sotun_model::load_app(&dir)?;
                sotun_model::validate_app(&app, &dir.display().to_string())?;
                (vec![app], ())
            } else {
                (sotun_server::load_apps(&dir)?.0, ())
            };
            Ok(json!({ "ok": true, "apps": apps.iter().map(|a| &a.app).collect::<Vec<_>>() }))
        }
        Cmd::New { app, dir } => apps_cmd::scaffold(&app, &apps_cmd::apps_dir(dir)),
        Cmd::Gen { .. } => later("M3"),
        Cmd::Plan { tenant, fresh } => apps_cmd::plan(tenant.as_deref(), fresh, json_out).await,
        Cmd::Mcp { .. } => later("M3"),
    }
}
