use std::net::SocketAddr;
use std::path::PathBuf;

use sotun_types::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnv {
    Dev,
    Prod,
}

/// Runtime settings. Read from the process environment after loading `./.env` (if present).
///
/// | Variable | Default | Meaning |
/// |---|---|---|
/// | `SOTUN_DATABASE_URL` | required | Postgres URL of the runtime role `sotun_app` (RLS-bound) |
/// | `SOTUN_OWNER_DATABASE_URL` | = `SOTUN_DATABASE_URL` | URL of the owner role `sotun_owner`, used only for migrations |
/// | `SOTUN_BIND` | `127.0.0.1:8700` | listen address |
/// | `SOTUN_DATA_DIR` | `./data` | files, attachments, exports |
/// | `SOTUN_ENV` | `dev` | `dev` or `prod` (prod: Secure cookies) |
/// | `SOTUN_PUBLIC_URL` | `http://<bind>` | external base URL (links in mails, CORS origin) |
/// | `SOTUN_APPS_DIR` | `./apps` | folder of app definitions loaded at start |
/// | `SOTUN_TRUST_PROXY` | off | `1`: take the client address from `X-Forwarded-For` (only behind a reverse proxy that sets it) |
/// | `SOTUN_MAX_TENANTS_PER_USER` | `10` | workspaces one user may create (`0` = no limit) |
/// | `RUST_LOG` | `info` | tracing filter |
#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub owner_database_url: String,
    pub bind: SocketAddr,
    pub data_dir: PathBuf,
    pub apps_dir: PathBuf,
    pub env: RunEnv,
    pub public_url: String,
    /// `SOTUN_TRUST_PROXY`: use `X-Forwarded-For` as the client address. Off by default: a client
    /// can send that header itself, so trusting it without a proxy defeats per-address limits.
    pub trust_proxy: bool,
    /// `SOTUN_MAX_TENANTS_PER_USER`: workspaces one user may create; `0` = unlimited.
    pub max_tenants_per_user: u32,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let _ = dotenvy::dotenv();
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let database_url = var("SOTUN_DATABASE_URL").ok_or_else(|| {
            Error::new(500, "config.missing")
                .detail("SOTUN_DATABASE_URL is not set (see .env.example)")
        })?;
        let owner_database_url =
            var("SOTUN_OWNER_DATABASE_URL").unwrap_or_else(|| database_url.clone());
        let bind: SocketAddr = var("SOTUN_BIND")
            .unwrap_or_else(|| "127.0.0.1:8700".into())
            .parse()
            .map_err(|_| {
                Error::new(500, "config.invalid").detail("SOTUN_BIND must be host:port")
            })?;
        let env = match var("SOTUN_ENV").as_deref() {
            Some("prod") | Some("production") => RunEnv::Prod,
            _ => RunEnv::Dev,
        };
        Ok(Self {
            database_url,
            owner_database_url,
            bind,
            data_dir: var("SOTUN_DATA_DIR")
                .unwrap_or_else(|| "./data".into())
                .into(),
            apps_dir: var("SOTUN_APPS_DIR")
                .unwrap_or_else(|| "./apps".into())
                .into(),
            env,
            public_url: var("SOTUN_PUBLIC_URL").unwrap_or_else(|| format!("http://{bind}")),
            trust_proxy: matches!(
                var("SOTUN_TRUST_PROXY").as_deref(),
                Some("1" | "true" | "yes" | "on")
            ),
            max_tenants_per_user: var("SOTUN_MAX_TENANTS_PER_USER")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(10),
        })
    }

    pub fn secure_cookies(&self) -> bool {
        self.env == RunEnv::Prod
    }
}
