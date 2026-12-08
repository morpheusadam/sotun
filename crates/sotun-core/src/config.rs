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
/// | `SOTUN_OWNER_DATABASE_URL` | none | URL of the owner role `sotun_owner` (DDL). Only `migrate`, `plan` and `provisioner` need it; `serve` drops it (see `sotun_server::serve_config`) |
/// | `SOTUN_BIND` | `127.0.0.1:8700` | listen address |
/// | `SOTUN_DATA_DIR` | `./data` | files, attachments, exports |
/// | `SOTUN_ENV` | `dev` | `dev` or `prod` (prod: Secure cookies) |
/// | `SOTUN_PUBLIC_URL` | `http://<bind>` | external base URL (links in mails, CORS origin; `https://` also turns on Secure cookies) |
/// | `SOTUN_APPS_DIR` | `./apps` | folder of app definitions loaded at start |
/// | `SOTUN_TRUST_PROXY` | off | `1`: take the client address from `X-Forwarded-For` (only behind a reverse proxy that sets it) |
/// | `SOTUN_MAX_TENANTS_PER_USER` | `10` | workspaces one user may create (`0` = no limit) |
/// | `RUST_LOG` | `info` | tracing filter |
#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    /// Owner (DDL) role URL. Empty when `SOTUN_OWNER_DATABASE_URL` is unset: there is no fallback
    /// to `database_url`. Read it through [`Config::owner_url`].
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
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Build the settings from any key lookup (the process environment in `from_env`). Pure, so
    /// tests do not race on global state.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let var = |k: &str| get(k).filter(|v| !v.trim().is_empty());
        let database_url = var("SOTUN_DATABASE_URL").ok_or_else(|| {
            Error::new(500, "config.missing")
                .detail("SOTUN_DATABASE_URL is not set (see .env.example)")
        })?;
        // No fallback to the runtime URL: the runtime role has no DDL rights, and a server
        // process must not silently pick up the owner role either.
        let owner_database_url = var("SOTUN_OWNER_DATABASE_URL").unwrap_or_default();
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

    /// The owner (DDL) URL, `None` when `SOTUN_OWNER_DATABASE_URL` is unset.
    pub fn owner_url(&self) -> Option<&str> {
        let u = self.owner_database_url.trim();
        (!u.is_empty()).then_some(u)
    }

    /// The owner URL for commands that need DDL rights (`migrate`, `plan`, `provisioner`).
    pub fn require_owner_url(&self) -> Result<&str> {
        self.owner_url().ok_or_else(|| {
            Error::new(500, "config.missing")
                .detail("SOTUN_OWNER_DATABASE_URL is not set (this command needs the owner role)")
        })
    }

    /// Cookies carry `Secure` in production and whenever the public URL is https, so a
    /// TLS-terminated deployment that forgot `SOTUN_ENV=prod` still gets the flag.
    pub fn secure_cookies(&self) -> bool {
        self.env == RunEnv::Prod
            || self
                .public_url
                .trim()
                .to_ascii_lowercase()
                .starts_with("https://")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(pairs: &[(&str, &str)]) -> Config {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::from_lookup(move |k| pairs.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone()))
            .expect("config")
    }

    const APP: (&str, &str) = ("SOTUN_DATABASE_URL", "postgres://app@h/db");

    #[test]
    fn owner_url_is_none_when_unset() {
        let c = cfg(&[APP]);
        assert_eq!(c.owner_url(), None);
        assert!(
            c.owner_database_url.is_empty(),
            "no fallback to the app URL"
        );
        assert!(c.require_owner_url().is_err());
        let c = cfg(&[APP, ("SOTUN_OWNER_DATABASE_URL", "postgres://owner@h/db")]);
        assert_eq!(c.owner_url(), Some("postgres://owner@h/db"));
        assert!(c.require_owner_url().is_ok());
        let c = cfg(&[APP, ("SOTUN_OWNER_DATABASE_URL", "   ")]);
        assert_eq!(c.owner_url(), None, "blank counts as unset");
    }

    #[test]
    fn secure_cookies_follow_env_or_https() {
        assert!(!cfg(&[APP]).secure_cookies(), "dev over http");
        assert!(cfg(&[APP, ("SOTUN_ENV", "prod")]).secure_cookies(), "prod");
        assert!(
            cfg(&[APP, ("SOTUN_PUBLIC_URL", "https://app.example.com")]).secure_cookies(),
            "https public url even in dev"
        );
        assert!(
            !cfg(&[APP, ("SOTUN_PUBLIC_URL", "http://app.example.com")]).secure_cookies(),
            "http public url in dev"
        );
    }
}
