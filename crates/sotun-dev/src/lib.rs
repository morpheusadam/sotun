//! `sotun dev <app dir>`: the inner loop of building an app.
//!
//! One command runs the server on the app folder, watches the definition files, and applies
//! every save to a dev workspace without a restart: the files are re-read and validated, the
//! workspace's tables are migrated (safe steps), and the HTTP router, OpenAPI, MCP tools and the
//! web UI's metadata all switch to the new definitions. A broken save prints every problem with
//! its path and a fix hint and leaves the previous definitions serving.
//!
//! Safety: the dev workspace has a published login, so `sotun dev` refuses `SOTUN_ENV=prod` and
//! any bind address that is not loopback.
//!
//! Layout: [`load`] reads the files, [`diff`] says what changed, [`reload`] decides what to do
//! on a save (behind the [`reload::Applier`] trait, so it is tested without a database),
//! [`runtime`] is the real applier, [`swap`] is the hot-swappable router, [`hub`] and [`routes`]
//! publish the events (terminal and `/__dev/events`), [`watch`] debounces file events, [`seed`]
//! creates the dev user and workspace, [`msg`] and [`render`] print in English or Persian.

pub mod diff;
pub mod hub;
pub mod load;
pub mod msg;
pub mod reload;
pub mod render;
pub mod routes;
pub mod runtime;
pub mod seed;
pub mod swap;
pub mod watch;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use sotun_core::{Config, RunEnv};
use sotun_server::Limits;
use sotun_types::{Error, Result};

use crate::hub::Hub;
use crate::msg::{Lang, Msg, text};
use crate::reload::Reloader;
use crate::runtime::DevApplier;
use crate::swap::Swap;

/// Options of `sotun dev`.
#[derive(Debug, Clone)]
pub struct Options {
    /// An app folder (has `app.yaml`) or a folder of app folders.
    pub path: PathBuf,
    /// Listen address; default `SOTUN_BIND` (`127.0.0.1:8700`). Must be loopback.
    pub bind: Option<SocketAddr>,
    /// Built web app to serve; default `web/dist`.
    pub web: PathBuf,
    pub lang: Lang,
    /// Watch by polling instead of OS events.
    pub poll: bool,
    /// Quiet time after the last file event before reloading.
    pub debounce: Duration,
}

impl Options {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            bind: None,
            web: PathBuf::from("web/dist"),
            lang: Lang::from_env(),
            poll: std::env::var("SOTUN_DEV_POLL")
                .is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes" | "on")),
            debounce: Duration::from_millis(150),
        }
    }
}

/// Does this PostgreSQL URL point at this machine (a loopback address, `localhost` or a unix
/// socket)? `sotun dev` creates a user with a published password, so it only runs against a local
/// database unless told otherwise.
pub fn db_url_is_local(url: &str) -> bool {
    if url.trim().is_empty() {
        return false; // no URL at all is not "this machine" (API-5)
    }
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let (authority, query) = match rest.split_once('?') {
        Some((a, q)) => (a, q),
        None => (rest, ""),
    };
    let authority = authority.split('/').next().unwrap_or("");
    let hostport = authority.rsplit('@').next().unwrap_or("");
    let mut hosts: Vec<String> = hostport
        .split(',')
        .map(|hp| {
            if let Some(v6) = hp.strip_prefix('[') {
                v6.split(']').next().unwrap_or("").to_string()
            } else {
                hp.split(':').next().unwrap_or("").to_string()
            }
        })
        .collect();
    // `?host=...` overrides the authority (the usual way to name a unix socket directory).
    for kv in query.split('&') {
        if let Some(v) = kv.strip_prefix("host=") {
            hosts = v.split(',').map(str::to_string).collect();
        }
    }
    hosts.iter().all(|h| {
        let h = h.trim().to_ascii_lowercase();
        h.is_empty()
            || h == "localhost"
            || h.starts_with('/')
            || h.starts_with("%2f")
            || h.parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

/// The checks that must pass before anything starts. Returns the address to listen on.
/// `SOTUN_DEV_ALLOW_REMOTE_DB=1` lifts the local-database check.
pub fn guard(cfg: &Config, bind: Option<SocketAddr>) -> Result<SocketAddr> {
    let allow_remote = std::env::var("SOTUN_DEV_ALLOW_REMOTE_DB")
        .is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes" | "on"));
    guard_with(cfg, bind, allow_remote)
}

/// [`guard`] with the remote-database switch given explicitly (so tests do not touch the
/// process environment).
pub fn guard_with(
    cfg: &Config,
    bind: Option<SocketAddr>,
    allow_remote_db: bool,
) -> Result<SocketAddr> {
    if cfg.env == RunEnv::Prod {
        return Err(Error::forbidden("dev.refused_prod").detail(
            "`sotun dev` creates a user with a published password and must not run with SOTUN_ENV=prod; use `sotun serve`",
        ));
    }
    let addr = bind.unwrap_or(cfg.bind);
    if !addr.ip().is_loopback() {
        return Err(Error::bad_request("dev.bind_not_loopback").detail(format!(
            "`sotun dev` only listens on a loopback address (127.0.0.1 or ::1), not {addr}: its dev login is public"
        )));
    }
    // dev migrates, so it needs the owner role: say which variable is missing (API-5)
    let owner = cfg.require_owner_url()?;
    if !allow_remote_db && !(db_url_is_local(&cfg.database_url) && db_url_is_local(owner))
    {
        return Err(Error::forbidden("dev.remote_database").detail(
            "`sotun dev` creates a user with a published password, so it only runs against a database on this machine (localhost, a loopback address or a unix socket); set SOTUN_DEV_ALLOW_REMOTE_DB=1 if you really mean to use this one",
        ));
    }
    Ok(addr)
}

fn say(lang: Lang, m: &Msg) {
    eprintln!("{}", text(lang, m));
}

/// Run until Ctrl-C. A first load that fails stops the command with the problem JSON, like the
/// other CLI commands; failures after that keep the server up and are printed in full.
pub async fn run(opts: Options) -> Result<()> {
    let mut cfg = Config::from_env()?;
    let addr = guard(&cfg, opts.bind)?;
    if cfg.public_url == format!("http://{}", cfg.bind) {
        cfg.public_url = format!("http://{addr}");
    }
    cfg.bind = addr;
    let lang = opts.lang;

    // Fail fast on a wrong path or an empty folder, before touching the database.
    load::resolve_dirs(&opts.path)?;

    let limits = Limits::from_env();
    let owner = sotun_db::connect(cfg.require_owner_url()?, 2).await?;
    sotun_db::migrate(&owner).await?;
    let pool = sotun_db::connect(&cfg.database_url, limits.db_pool_max).await?;
    let dev = seed::ensure(&pool).await?;

    let hub = Hub::new();
    let swap = Swap::new(axum::Router::new());
    let applier = DevApplier::new(
        cfg.clone(),
        pool.clone(),
        dev.tenant_id,
        limits,
        opts.web.clone(),
        swap.clone(),
    );
    let mut reloader = Reloader::new(opts.path.clone(), applier);
    let first = reloader.reload().await;
    if let hub::DevEvent::Failed { error, .. } = first {
        return Err(error);
    }
    say(
        lang,
        &Msg::Loaded {
            apps: reloader.current().len(),
        },
    );
    for line in render::event_lines(lang, &first).into_iter().skip(1) {
        eprintln!("{line}");
    }
    hub.publish(first);

    let (guard, mut changes) = watch::watch(&opts.path, opts.poll)?;
    let front = routes::router(hub.clone())
        .merge(swap.router())
        .layer(axum::middleware::from_fn(routes::loopback_host_only));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| Error::unavailable().detail(format!("bind {addr}: {e}")))?;
    say(
        lang,
        &Msg::Listening {
            url: format!("http://{addr}"),
            web: opts.web.display().to_string(),
        },
    );
    if !opts.web.join("index.html").is_file() {
        say(
            lang,
            &Msg::WebMissing {
                web: opts.web.display().to_string(),
            },
        );
    }
    say(
        lang,
        &Msg::Login {
            email: seed::EMAIL.into(),
            password: seed::PASSWORD.into(),
            workspace: seed::SLUG.into(),
        },
    );
    let shown = watch::display(&opts.path).display().to_string();
    say(
        lang,
        &Msg::Watching {
            path: if guard.polling {
                format!("{shown} (polling)")
            } else {
                shown
            },
        },
    );

    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let mut server = tokio::spawn(async move {
        axum::serve(
            listener,
            front.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async {
            let _ = stop_rx.await;
        })
        .await
    });

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            batch = watch::next_batch(&mut changes, opts.debounce) => {
                if batch.is_none() {
                    break;
                }
                let ev = reloader.reload().await;
                for line in render::event_lines(lang, &ev) {
                    eprintln!("{line}");
                }
                hub.publish(ev);
            }
        }
    }
    // Open browser tabs hold `/__dev/events` streams that never end by themselves: close them,
    // then give the server a moment to finish; a stuck connection must not make Ctrl-C hang (the
    // signal handler is already consumed, so a second Ctrl-C would do nothing).
    hub.shutdown();
    let _ = stop_tx.send(());
    if tokio::time::timeout(Duration::from_secs(3), &mut server)
        .await
        .is_err()
    {
        server.abort();
    }
    say(lang, &Msg::Stopped);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(env: RunEnv, bind: &str) -> Config {
        Config {
            database_url: "postgres://sotun@localhost:55432/sotun".into(),
            owner_database_url: "postgres://sotun@localhost:55432/sotun".into(),
            bind: bind.parse().unwrap(),
            data_dir: "./data".into(),
            apps_dir: "./apps".into(),
            env,
            public_url: format!("http://{bind}"),
            trust_proxy: false,
            max_tenants_per_user: 10,
        }
    }

    #[test]
    fn dev_mode_on_loopback_is_allowed() {
        let c = cfg(RunEnv::Dev, "127.0.0.1:8700");
        assert_eq!(
            guard_with(&c, None, false).unwrap(),
            "127.0.0.1:8700".parse().unwrap()
        );
        let v6: SocketAddr = "[::1]:9000".parse().unwrap();
        assert_eq!(guard_with(&c, Some(v6), false).unwrap(), v6);
    }

    #[test]
    fn prod_is_refused() {
        let e = guard_with(&cfg(RunEnv::Prod, "127.0.0.1:8700"), None, false).unwrap_err();
        assert_eq!(e.code, "dev.refused_prod");
        assert_eq!(e.status, 403);
    }

    #[test]
    fn a_public_bind_is_refused_from_the_flag_and_from_the_environment() {
        let c = cfg(RunEnv::Dev, "127.0.0.1:8700");
        let public: SocketAddr = "0.0.0.0:8700".parse().unwrap();
        assert_eq!(
            guard_with(&c, Some(public), false).unwrap_err().code,
            "dev.bind_not_loopback"
        );
        let c = cfg(RunEnv::Dev, "192.168.1.5:8700");
        assert_eq!(
            guard_with(&c, None, false).unwrap_err().code,
            "dev.bind_not_loopback"
        );
    }
}

#[cfg(test)]
mod database_guard_tests {
    use super::*;

    #[test]
    fn local_database_urls_are_recognised() {
        for url in [
            "postgres://u:p@localhost:5432/db",
            "postgres://u:p@127.0.0.1:55432/db",
            "postgres://u:p@[::1]:5432/db",
            "postgresql://u@localhost/db?sslmode=disable",
            "postgres:///db",
            "postgres://u@/db?host=/var/run/postgresql",
            "postgres://u@%2Fvar%2Frun%2Fpostgresql/db",
            "postgres://u:p%40ss@LOCALHOST/db",
        ] {
            assert!(db_url_is_local(url), "{url} is local");
        }
    }

    #[test]
    fn remote_database_urls_are_recognised() {
        for url in [
            "postgres://u:p@db.example.com:5432/db",
            "postgres://u:p@10.0.0.5/db",
            "postgres://u:p@postgres:5432/db",
            "postgres://u:p@localhost.evil.example/db",
            // a `localhost` in the password or the database name does not make it local
            "postgres://u:localhost@db.example.com/localhost",
            "postgres://u@localhost,db.example.com/db",
            "postgres://u@localhost/db?host=db.example.com",
            // no URL at all
            "",
            "  ",
        ] {
            assert!(!db_url_is_local(url), "{url} is remote");
        }
    }

    fn cfg(url: &str) -> Config {
        Config {
            database_url: url.into(),
            owner_database_url: "postgres://owner@localhost/db".into(),
            bind: "127.0.0.1:8700".parse().unwrap(),
            data_dir: "./data".into(),
            apps_dir: "./apps".into(),
            env: RunEnv::Dev,
            public_url: "http://127.0.0.1:8700".into(),
            trust_proxy: false,
            max_tenants_per_user: 10,
        }
    }

    #[test]
    fn a_remote_database_is_refused_unless_allowed() {
        let c = cfg("postgres://u:p@db.example.com/db");
        let e = guard_with(&c, None, false).unwrap_err();
        assert_eq!(e.code, "dev.remote_database");
        assert_eq!(e.status, 403);
        assert!(guard_with(&c, None, true).is_ok());
        let mut owner_remote = cfg("postgres://u@localhost/db");
        owner_remote.owner_database_url = "postgres://o@db.example.com/db".into();
        assert_eq!(
            guard_with(&owner_remote, None, false).unwrap_err().code,
            "dev.remote_database"
        );
    }

    #[test]
    fn a_missing_owner_url_is_named_not_mistaken_for_a_remote_one() {
        let mut c = cfg("postgres://u@localhost/db");
        c.owner_database_url = String::new();
        let e = guard_with(&c, None, false).unwrap_err();
        assert_eq!(e.code, "config.missing", "{e:?}");
        assert!(format!("{e:?}").contains("SOTUN_OWNER_DATABASE_URL"));
    }
}
