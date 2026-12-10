//! `sotun`: the CLI door. Every command prints JSON on stdout when `--json` is given (agents),
//! otherwise short human text. Errors are the problem JSON on stderr, exit code 1.
//!
//! Local mode talks to the database as the machine's operator. With `--server URL --token T` (or
//! `SOTUN_SERVER` / `SOTUN_TOKEN`) `caps`, `call`, `login`, `token` and `mcp` go through the public
//! HTTP API instead, as the token's user: `sotun --server URL --token T call crm.lead.create
//! --tenant acme --data '{...}'`. For `call`, `--json '<value>'` is accepted as `--data '<value>'`.

use std::path::PathBuf;

mod apps_cmd;
mod doors;
#[cfg(feature = "fusion")]
mod fusion_cmd;
mod remote;

use clap::{Parser, Subcommand};
use serde_json::json;
use sotun_core::Config;
use sotun_kernel::Ctx;
use sotun_types::{Door, Error, Result};

#[derive(Parser)]
#[command(
    name = "sotun",
    version,
    about = "Sotun: agent-first, model-driven business app engine"
)]
struct Cli {
    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,
    /// Base URL of a running server (`http://host:8700`); switches caps/call/login/token/mcp to remote mode.
    #[arg(long, global = true, env = "SOTUN_SERVER")]
    server: Option<String>,
    /// API token (`stn_...`) or session token for `--server`.
    #[arg(long, global = true, env = "SOTUN_TOKEN", hide_env_values = true)]
    token: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the HTTP server (reads SOTUN_* env / .env).
    Serve,
    /// Develop an app: run the server on an app folder, watch its definition files and apply every
    /// save live (dev workspace, loopback only, refuses SOTUN_ENV=prod).
    Dev {
        /// An app folder (has app.yaml) or a folder of app folders.
        path: PathBuf,
        /// Listen address (loopback only). Default: SOTUN_BIND.
        #[arg(long)]
        bind: Option<std::net::SocketAddr>,
        /// Built web app to serve.
        #[arg(long, default_value = "web/dist")]
        web: PathBuf,
        /// Message language: en or fa. Default: SOTUN_LANG or en.
        #[arg(long)]
        lang: Option<String>,
        /// Watch by polling (network drives, containers). Also SOTUN_DEV_POLL=1.
        #[arg(long)]
        poll: bool,
    },
    /// Apply platform migrations, then app tables, then open provisioning requests (SOTUN_OWNER_DATABASE_URL).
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
    /// Create model schemas that `serve` asked for (needs SOTUN_OWNER_DATABASE_URL; run it as its own process next to `serve`).
    Provisioner {
        /// Serve the open requests once and exit (default: keep listening).
        #[arg(long)]
        once: bool,
    },
    /// Check config, database reachability and loaded apps.
    Doctor,
    /// List kernel capabilities (all doors locally; the HTTP ones with --server).
    Caps,
    /// Call a capability: `sotun call sotun.system.ping '{}'`. Local = operator; remote = the token's user.
    Call {
        id: String,
        /// Input JSON (`-` = stdin, `@file` = file). `--data` wins when both are given.
        #[arg(default_value = "{}")]
        input: String,
        #[arg(long)]
        data: Option<String>,
        /// Workspace slug (remote or with --token); the local operator needs the workspace uuid.
        #[arg(long)]
        tenant: Option<String>,
        /// Makes a retried command safe (sent as `Idempotency-Key`).
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Log in to `--server` and print a session token (set SOTUN_PASSWORD or use --password-stdin).
    Login {
        #[arg(long)]
        email: String,
        #[arg(long)]
        password_stdin: bool,
    },
    /// Create, list and revoke API tokens.
    Token {
        #[command(subcommand)]
        cmd: doors::TokenCmd,
    },
    /// Grant, revoke or list platform operators (local database only; the first user is no longer one).
    Operator {
        #[command(subcommand)]
        cmd: OperatorCmd,
    },
    /// Validate app definitions in SOTUN_APPS_DIR (or the given folder).
    Validate { dir: Option<PathBuf> },
    /// Scaffold a new app folder in SOTUN_APPS_DIR.
    New {
        app: String,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Generate artifacts from definitions.
    Gen {
        #[command(subcommand)]
        what: GenCmd,
    },
    /// Print the DDL for app definitions: per workspace against the database, or `--fresh` for a new one.
    Plan {
        #[arg(long)]
        tenant: Option<String>,
        #[arg(long)]
        fresh: bool,
    },
    /// Map foreign repositories and learn from them (fusion.db, local only).
    #[cfg(feature = "fusion")]
    Fusion {
        /// The learning database. Default: ~/.local/share/sotun/fusion.db.
        #[arg(long, global = true, env = "SOTUN_FUSION_DB")]
        db: Option<PathBuf>,
        #[command(subcommand)]
        cmd: fusion_cmd::FusionCmd,
    },
    /// Run the MCP server on stdio (every capability on the MCP door becomes a tool).
    /// Local: in-process, as --token's user or the operator. With --server: a bridge to its /mcp.
    Mcp {
        /// Workspace slug.
        #[arg(long)]
        tenant: Option<String>,
    },
}

#[derive(Subcommand)]
enum OperatorCmd {
    /// Make an existing user a platform operator.
    Grant { email: String },
    /// Remove operator rights from a user.
    Revoke { email: String },
    /// List platform operators.
    List,
}

#[derive(Subcommand)]
enum GenCmd {
    /// OpenAPI 3.1 of every HTTP capability and model route (no database needed).
    Openapi {
        /// Write to this file instead of stdout.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Apps folder (default SOTUN_APPS_DIR or ./apps).
        #[arg(long)]
        apps: Option<PathBuf>,
        /// `servers[0].url` (default SOTUN_PUBLIC_URL).
        #[arg(long)]
        server_url: Option<String>,
    },
}

fn init_logs() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn,tower_http=info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

#[tokio::main]
async fn main() {
    init_logs();
    let cli = Cli::parse_from(rewrite_args(std::env::args().collect()));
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
            eprintln!(
                "{}",
                serde_json::to_string_pretty(&e).unwrap_or_else(|_| e.to_string())
            );
            std::process::exit(1);
        }
    }
}

/// `call ... --json '{...}'` reads like `--data`: when `--json` is followed by a JSON value (not a
/// flag), it is the input.
fn rewrite_args(mut args: Vec<String>) -> Vec<String> {
    for i in 1..args.len().saturating_sub(1) {
        if args[i] == "--json" && matches!(args[i + 1].trim_start().chars().next(), Some('{' | '['))
        {
            args[i] = "--data".into();
        }
    }
    args
}

async fn run(cli: Cli, json_out: bool) -> Result<serde_json::Value> {
    let conn = doors::Conn {
        server: cli.server.clone(),
        token: cli.token.clone(),
    };
    match cli.cmd {
        Cmd::Serve => {
            sotun_server::serve(Config::from_env()?).await?;
            Ok(serde_json::Value::Null)
        }
        Cmd::Migrate {
            tenant,
            allow_destructive,
            platform_only,
        } => {
            let cfg = Config::from_env()?;
            let pool = sotun_db::connect(cfg.require_owner_url()?, 2).await?;
            sotun_db::migrate(&pool).await?;
            if platform_only {
                return Ok(json!("migrations applied"));
            }
            let apps = apps_cmd::migrate(tenant.as_deref(), allow_destructive).await?;
            Ok(json!({ "platform": "migrations applied", "apps": apps }))
        }
        Cmd::Dev {
            path,
            bind,
            web,
            lang,
            poll,
        } => {
            let mut opts = sotun_dev::Options::new(path);
            opts.bind = bind;
            opts.web = web;
            if let Some(l) = lang {
                opts.lang = sotun_dev::msg::Lang::parse(&l);
            }
            opts.poll |= poll;
            sotun_dev::run(opts).await?;
            Ok(serde_json::Value::Null)
        }
        Cmd::Provisioner { once } => apps_cmd::provisioner(once).await,
        Cmd::Doctor => {
            let cfg = Config::from_env()?;
            let db = match sotun_db::connect(&cfg.database_url, 1).await {
                Ok(p) => sotun_db::ping(&p)
                    .await
                    .map(|_| "ok".to_string())
                    .unwrap_or_else(|e| e.to_string()),
                Err(e) => e.to_string(),
            };
            let apps = sotun_server::load_apps(&cfg.apps_dir)
                .map(|(a, _)| a.into_iter().map(|a| a.app).collect::<Vec<_>>());
            Ok(
                json!({ "bind": cfg.bind.to_string(), "env": format!("{:?}", cfg.env), "database": db, "apps_dir": cfg.apps_dir, "apps": apps.map_err(|e| serde_json::to_value(e).unwrap_or_default()) .unwrap_or_else(|e| vec![e.to_string()]) }),
            )
        }
        Cmd::Caps => match conn.remote()? {
            Some(r) => doors::remote_caps(&r).await,
            None => {
                let cfg = Config::from_env()?;
                let pool = sotun_db::connect(&cfg.database_url, 2).await?;
                let kernel = sotun_server::build_kernel(&cfg, &pool)?;
                Ok(
                    serde_json::to_value(kernel.capabilities_snapshot(Door::Internal))
                        .unwrap_or_default(),
                )
            }
        },
        Cmd::Call {
            id,
            input,
            data,
            tenant,
            idempotency_key,
        } => {
            let input = doors::read_input(data, input)?;
            if let Some(r) = conn.remote()? {
                return doors::remote_call(&r, &id, tenant.as_deref(), &input, idempotency_key)
                    .await;
            }
            let cfg = Config::from_env()?;
            let pool = sotun_db::connect(&cfg.database_url, 2).await?;
            let kernel = sotun_server::build_kernel(&cfg, &pool)?;
            let operator = doors::operator_principal(&cfg, tenant.as_deref()).await?;
            let ctx = Ctx::new(&kernel, operator, Door::Cli).with_idempotency_key(idempotency_key);
            kernel.execute(ctx, &id, input).await
        }
        Cmd::Login {
            email,
            password_stdin,
        } => {
            let r = conn.remote()?.ok_or_else(|| {
                Error::bad_request("cli.server_required")
                    .detail("login needs --server URL (or SOTUN_SERVER)")
            })?;
            doors::login(&r, &email, password_stdin).await
        }
        Cmd::Token { cmd } => match conn.remote()? {
            Some(r) => doors::token_remote(&r, cmd).await,
            None => {
                let cfg = Config::from_env()?;
                let pool = sotun_db::connect(&cfg.database_url, 2).await?;
                doors::token_local(&pool, cmd).await
            }
        },
        Cmd::Operator { cmd } => {
            let cfg = Config::from_env()?;
            let pool = sotun_db::connect(&cfg.database_url, 2).await?;
            match cmd {
                OperatorCmd::Grant { email } => {
                    let u = sotun_auth::service::set_operator(&pool, &email, true).await?;
                    Ok(json!({ "ok": true, "user": u }))
                }
                OperatorCmd::Revoke { email } => {
                    let u = sotun_auth::service::set_operator(&pool, &email, false).await?;
                    Ok(json!({ "ok": true, "user": u }))
                }
                OperatorCmd::List => {
                    let ops = sotun_auth::service::list_operators(&pool).await?;
                    Ok(json!({ "operators": ops }))
                }
            }
        }
        Cmd::Validate { dir } => {
            let dir = match dir {
                Some(d) => d,
                None => Config::from_env()
                    .map(|c| c.apps_dir)
                    .unwrap_or_else(|_| PathBuf::from("apps")),
            };
            let (apps, _) = if dir.join("app.yaml").is_file() {
                let app = sotun_model::load_app(&dir)?;
                sotun_model::validate_app(&app, &dir.display().to_string())?;
                (vec![app], ())
            } else {
                (sotun_server::load_apps(&dir)?.0, ())
            };
            sotun_server::check_plugins(&apps)?;
            Ok(json!({ "ok": true, "apps": apps.iter().map(|a| &a.app).collect::<Vec<_>>() }))
        }
        Cmd::New { app, dir } => apps_cmd::scaffold(&app, &apps_cmd::apps_dir(dir)),
        Cmd::Gen {
            what:
                GenCmd::Openapi {
                    output,
                    apps,
                    server_url,
                },
        } => doors::gen_openapi(output, apps, server_url),
        Cmd::Plan { tenant, fresh } => apps_cmd::plan(tenant.as_deref(), fresh, json_out).await,
        #[cfg(feature = "fusion")]
        Cmd::Fusion { db, cmd } => fusion_cmd::run(db, cmd).await,
        Cmd::Mcp { tenant } => {
            match conn.remote()? {
                Some(r) => doors::mcp_bridge(&r, tenant.as_deref()).await?,
                None => doors::mcp_local(&Config::from_env()?, conn.token.clone(), tenant).await?,
            }
            Ok(serde_json::Value::Null)
        }
    }
}
