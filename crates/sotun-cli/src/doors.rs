//! Door commands of the CLI: calls against a running server, login, API tokens, the MCP stdio
//! server and OpenAPI generation.
//!
//! Two modes share the commands:
//! - **local** (no `--server`): talks to the database directly, as the machine's operator. This is
//!   how the first token is made on the server host.
//! - **remote** (`--server URL`): speaks the public HTTP API with `--token` (or `SOTUN_TOKEN`).

use std::path::PathBuf;

use clap::Subcommand;
use serde_json::{Value, json};
use sotun_core::Config;
use sotun_db::sqlx::PgPool;
use sotun_db::sqlx::postgres::PgPoolOptions;
use sotun_types::{Error, FieldError, Principal, Result};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use uuid::Uuid;

use crate::remote::Remote;

/// `--server` / `--token` (or `SOTUN_SERVER` / `SOTUN_TOKEN`).
pub struct Conn {
    pub server: Option<String>,
    pub token: Option<String>,
}

impl Conn {
    pub fn remote(&self) -> Result<Option<Remote>> {
        self.server
            .as_deref()
            .map(|s| Remote::new(s, self.token.clone()))
            .transpose()
    }
}

fn bad(code: &str, detail: impl Into<String>) -> Error {
    Error::bad_request(code).detail(detail)
}

/// A value that ends up inside a URL path: letters, digits and `. _ -` only.
fn segment<'a>(s: &'a str, what: &str) -> Result<&'a str> {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        Ok(s)
    } else {
        Err(bad(
            "cli.bad_argument",
            format!("{what} `{s}` may only contain letters, digits, `.`, `_` and `-`"),
        ))
    }
}

/// Input JSON: the `--data` value or the positional one; `-` reads stdin, `@file` reads a file.
pub fn read_input(data: Option<String>, positional: String) -> Result<Value> {
    let raw = data.unwrap_or(positional);
    let text = if raw == "-" {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)
            .map_err(|e| bad("cli.stdin", e.to_string()))?;
        s
    } else if let Some(p) = raw.strip_prefix('@') {
        std::fs::read_to_string(p)
            .map_err(|e| bad("cli.file", format!("cannot read `{p}`: {e}")))?
    } else {
        raw
    };
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(&text).map_err(|e| bad("cli.invalid_json", e.to_string()))
}

// ---------------------------------------------------------------- remote capability calls

pub async fn remote_caps(r: &Remote) -> Result<Value> {
    r.json("GET", "/api/v1/capabilities", None, &[]).await
}

pub async fn remote_call(
    r: &Remote,
    id: &str,
    tenant: Option<&str>,
    input: &Value,
    idem: Option<String>,
) -> Result<Value> {
    let id = segment(id, "capability id")?;
    let path = match tenant {
        Some(t) => format!("/api/v1/t/{}/cap/{id}", segment(t, "workspace slug")?),
        None => format!("/api/v1/cap/{id}"),
    };
    let hs: Vec<(&str, String)> = idem.into_iter().map(|k| ("Idempotency-Key", k)).collect();
    r.json("POST", &path, Some(input), &hs).await
}

/// `sotun login`: exchange email + password for a session token (needed to manage API tokens).
pub async fn login(r: &Remote, email: &str, password_stdin: bool) -> Result<Value> {
    let password = if password_stdin {
        let mut s = String::new();
        std::io::stdin()
            .read_line(&mut s)
            .map_err(|e| bad("cli.stdin", e.to_string()))?;
        s.trim_end_matches(['\r', '\n']).to_string()
    } else {
        std::env::var("SOTUN_PASSWORD").map_err(|_| bad("cli.password_missing", "set SOTUN_PASSWORD or pass --password-stdin; a password on the command line would show in the process list"))?
    };
    let v = r
        .with_token(None)
        .json(
            "POST",
            "/api/v1/auth/login",
            Some(&json!({ "email": email, "password": password })),
            &[],
        )
        .await?;
    Ok(json!({
        "token": v.get("token"),
        "user": v.get("user"),
        "next": "export SOTUN_TOKEN=<token>; then `sotun token create --name <name>` mints a long-lived API token. A session token expires; an API token is for agents and CI."
    }))
}

// ---------------------------------------------------------------- API tokens

#[derive(Subcommand)]
pub enum TokenCmd {
    /// Create an API token (shown once). Needs a login session: `sotun login`, or `--user` on the server host.
    Create {
        #[arg(long)]
        name: String,
        /// Pin the token to one workspace (slug or uuid).
        #[arg(long)]
        tenant: Option<String>,
        /// Expire after this many days (1-365); default 90.
        #[arg(long)]
        days: Option<i64>,
        /// Local mode: the token's owner (email).
        #[arg(long)]
        user: Option<String>,
    },
    /// List your API tokens (never the secrets).
    List {
        #[arg(long)]
        user: Option<String>,
    },
    /// Revoke a token by id.
    Revoke {
        id: Uuid,
        #[arg(long)]
        user: Option<String>,
    },
}

pub async fn token_remote(r: &Remote, cmd: TokenCmd) -> Result<Value> {
    match cmd {
        TokenCmd::Create {
            name, tenant, days, ..
        } => {
            let tenant_id = match tenant {
                None => None,
                Some(t) => match Uuid::parse_str(&t) {
                    Ok(id) => Some(id),
                    Err(_) => {
                        let v = r
                            .json(
                                "GET",
                                &format!("/api/v1/t/{}", segment(&t, "workspace slug")?),
                                None,
                                &[],
                            )
                            .await?;
                        v.pointer("/tenant/id")
                            .and_then(Value::as_str)
                            .and_then(|s| Uuid::parse_str(s).ok())
                    }
                },
            };
            r.json(
                "POST",
                "/api/v1/auth/tokens",
                Some(&json!({ "name": name, "tenant_id": tenant_id, "expires_in_days": days })),
                &[],
            )
            .await
        }
        TokenCmd::List { .. } => r.json("GET", "/api/v1/auth/tokens", None, &[]).await,
        TokenCmd::Revoke { id, .. } => {
            r.json("DELETE", &format!("/api/v1/auth/tokens/{id}"), None, &[])
                .await
        }
    }
}

pub async fn token_local(pool: &PgPool, cmd: TokenCmd) -> Result<Value> {
    let need_user = |u: Option<String>| {
        u.ok_or_else(|| {
            bad(
                "cli.user_required",
                "local mode needs --user <email> (or use --server with a login session)",
            )
        })
    };
    match cmd {
        TokenCmd::Create {
            name,
            tenant,
            days,
            user,
        } => {
            let user = sotun_auth::service::user_by_email(pool, &need_user(user)?).await?;
            if name.trim().is_empty() {
                return Err(Error::validation(vec![FieldError::new(
                    "--name",
                    "auth.token_name_required",
                    "give the token a name",
                )]));
            }
            if let Some(d) = days
                && !(1..=sotun_auth::service::TOKEN_MAX_DAYS).contains(&d)
            {
                return Err(Error::validation(vec![FieldError::new(
                    "--days",
                    "auth.token_days_range",
                    "1 to 365 days, or leave it out for 90 days",
                )]));
            }
            let tenant_id = match tenant {
                None => None,
                Some(t) => match Uuid::parse_str(&t) {
                    Ok(id) => Some(id),
                    Err(_) => Some(
                        sotun_tenancy::service::resolve(pool, user.id, &t)
                            .await?
                            .ok_or_else(|| {
                                Error::not_found("tenant.not_found")
                                    .detail(format!("`{}` is not a workspace of {}", t, user.email))
                            })?
                            .0
                            .id,
                    ),
                },
            };
            let (id, token) =
                sotun_auth::service::create_api_token(pool, user.id, &name, tenant_id, days)
                    .await?;
            Ok(json!({ "id": id, "token": token, "note": "shown once; store it now" }))
        }
        TokenCmd::List { user } => {
            let user = sotun_auth::service::user_by_email(pool, &need_user(user)?).await?;
            Ok(json!({ "items": sotun_auth::service::list_api_tokens(pool, user.id).await? }))
        }
        TokenCmd::Revoke { id, user } => {
            let user = sotun_auth::service::user_by_email(pool, &need_user(user)?).await?;
            sotun_auth::service::revoke_api_token(pool, user.id, id).await?;
            Ok(json!({ "ok": true }))
        }
    }
}

// ---------------------------------------------------------------- local tenant + operator

/// Workspace id for the local operator: a uuid. Slugs cannot be resolved without a user because
/// `sotun.tenants` has forced row-level security (members only), also for the owner role; use the
/// uuid, or pass a token (`--token`) whose user is a member and give the slug.
pub async fn local_tenant(_cfg: &Config, t: &str) -> Result<Uuid> {
    Uuid::parse_str(t).map_err(|_| {
        Error::bad_request("cli.tenant_uuid_required").detail(format!("`{t}` is not a workspace id; the local operator needs the uuid (or use --token with the slug)"))
    })
}

pub async fn operator_principal(cfg: &Config, tenant: Option<&str>) -> Result<Principal> {
    let tenant_id = match tenant {
        Some(t) => Some(local_tenant(cfg, t).await?),
        None => None,
    };
    Ok(Principal {
        operator: true,
        tenant_id,
        ..Principal::anonymous()
    })
}

// ---------------------------------------------------------------- MCP

/// `sotun mcp`, local: the MCP server on stdio, in-process. With a token the caller is that
/// token's user (same rules as `/mcp`); without one it is the local operator.
pub async fn mcp_local(cfg: &Config, token: Option<String>, tenant: Option<String>) -> Result<()> {
    let pool = sotun_db::connect(&cfg.database_url, 4).await?;
    let kernel = sotun_server::build_kernel(cfg, &pool)?;
    let principal = match token {
        Some(t) => {
            let user = sotun_auth::service::resolve_bearer(&pool, &t).await?;
            sotun_server::mcp_http::principal_for(&pool, &user, tenant.as_deref()).await?
        }
        None => {
            tracing::warn!(
                "no --token: serving MCP as the local operator (platform admin); pass a token to act as a user"
            );
            operator_principal(cfg, tenant.as_deref()).await?
        }
    };
    sotun_mcp::serve_stdio(kernel, principal).await
}

/// `sotun --server URL mcp`: bridge stdio to the server's `/mcp`, for clients that only speak
/// stdio. One request at a time.
pub async fn mcp_bridge(r: &Remote, tenant: Option<&str>) -> Result<()> {
    let path = match tenant {
        Some(t) => format!("/mcp/{}", segment(t, "workspace slug")?),
        None => "/mcp".to_string(),
    };
    let io = |e: std::io::Error| Error::internal().detail(e.to_string());
    let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    while let Some(line) = lines.next_line().await.map_err(io)? {
        if line.trim().is_empty() {
            continue;
        }
        let reply: Option<Value> = match serde_json::from_str::<Value>(&line) {
            Err(e) => Some(rpc_error(Value::Null, -32700, &format!("parse error: {e}"))),
            Ok(req) => {
                let id = req.get("id").cloned();
                match r.send("POST", &path, Some(&req), &[]).await {
                    Ok(resp) if resp.status == 202 => None,
                    Ok(resp) if resp.status == 200 => {
                        serde_json::from_slice(&resp.body).ok().or_else(|| {
                            id.map(|i| rpc_error(i, -32603, "the server sent an unreadable reply"))
                        })
                    }
                    Ok(resp) => id.map(|i| rpc_error(i, -32000, &describe(&resp.error()))),
                    Err(e) => id.map(|i| rpc_error(i, -32000, &describe(&e))),
                }
            }
        };
        if let Some(v) = reply {
            out.write_all(format!("{v}\n").as_bytes())
                .await
                .map_err(io)?;
            out.flush().await.map_err(io)?;
        }
    }
    Ok(())
}

fn describe(e: &Error) -> String {
    format!(
        "{} ({}){}",
        e.code,
        e.status,
        e.detail
            .as_deref()
            .map(|d| format!(": {d}"))
            .unwrap_or_default()
    )
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

// ---------------------------------------------------------------- gen openapi

/// `sotun gen openapi`: the OpenAPI 3.1 document of every HTTP capability and model route, built
/// from the registry. Needs no database connection (the pool is never opened) and no
/// `SOTUN_DATABASE_URL`.
pub fn gen_openapi(
    out: Option<PathBuf>,
    apps: Option<PathBuf>,
    server_url: Option<String>,
) -> Result<Value> {
    let mut cfg = match Config::from_env() {
        Ok(c) => c,
        Err(e) if e.code == "config.missing" => Config {
            database_url: "postgres://offline@localhost/offline".into(),
            owner_database_url: "postgres://offline@localhost/offline".into(),
            bind: "127.0.0.1:8700".parse().map_err(|_| Error::internal())?,
            data_dir: "./data".into(),
            apps_dir: std::env::var("SOTUN_APPS_DIR")
                .unwrap_or_else(|_| "./apps".into())
                .into(),
            env: sotun_core::config::RunEnv::Dev,
            public_url: std::env::var("SOTUN_PUBLIC_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:8700".into()),
            trust_proxy: false,
            max_tenants_per_user: 10,
        },
        Err(e) => return Err(e),
    };
    if let Some(a) = apps {
        cfg.apps_dir = a;
    }
    let pool = PgPoolOptions::new()
        .connect_lazy(&cfg.database_url)
        .map_err(|e| Error::internal().detail(e.to_string()))?;
    let kernel = sotun_server::build_kernel(&cfg, &pool)?;
    let url = server_url.unwrap_or_else(|| cfg.public_url.clone());
    let doc = sotun_server::openapi::build(&kernel, Some(&url));
    match out {
        Some(p) => {
            let text = serde_json::to_string_pretty(&doc)
                .map_err(|e| Error::internal().detail(e.to_string()))?;
            std::fs::write(&p, text + "\n")
                .map_err(|e| bad("cli.file", format!("cannot write `{}`: {e}", p.display())))?;
            Ok(
                json!({ "written": p.display().to_string(), "paths": doc.get("paths").and_then(Value::as_object).map_or(0, |o| o.len()) }),
            )
        }
        None => Ok(doc),
    }
}
