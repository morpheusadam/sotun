//! App host (G8): everything an app with its own Rust plugins needs around the kernel, so a new
//! app writes a small `AppHost` value instead of copying `sotun serve | validate | migrate |
//! provisioner` (the Sarbast and portal servers used to each carry ~250 lines of it).
//!
//! The app supplies its name, its default `apps/` folder, the policy files of its Rust plugins and
//! an `extend` function that adds those plugins (and their resources) to the kernel builder.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use sotun_authz::PolicySet;
use sotun_core::Config;
use sotun_kernel::{Kernel, KernelBuilder};
use sotun_model::AppDef;
use sotun_store::{PgStore, StepKind, StoreHandle};
use sotun_types::{Door, Error, FieldError, Result};
use sqlx::PgPool;

use crate::{AppState, Limits, SystemPlugin, load_apps, router_with};

/// What a kernel is built for: `Check` (validate, migrate, tests, importers: use fakes for
/// anything that talks to the outside) or `Serve` (the real thing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostMode {
    Check,
    Serve,
}

/// Adds the app's Rust plugins and resources to the kernel builder.
pub type Extend = dyn Fn(KernelBuilder, HostMode) -> Result<KernelBuilder> + Send + Sync;

/// The policy rules of one Rust plugin crate.
pub struct PluginPolicies {
    /// Path shown in errors, e.g. `crates/my-party/policies.yaml`.
    pub file: String,
    /// The YAML text (usually `include_str!`).
    pub yaml: &'static str,
    /// When set, every rule may name only `<prefix>.*` capabilities.
    pub prefix: Option<String>,
}

/// One app's server: definitions, policies, plugins.
pub struct AppHost {
    /// Short name used in logs and error texts.
    pub name: &'static str,
    /// Default `apps/` folder (used when `SOTUN_APPS_DIR` is unset); resolve it at compile time
    /// with `concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps")`.
    pub apps_dir: PathBuf,
    /// Policy files of the Rust plugins.
    pub policies: Vec<PluginPolicies>,
    /// Capability ids that must exist after building (e.g. each plugin's `health.ping`).
    pub required_capabilities: Vec<String>,
    /// Refuse YAML apps that declare WASM plugins.
    pub forbid_wasm_plugins: bool,
    /// Adds the Rust plugins and their resources.
    pub extend: Box<Extend>,
}

impl AppHost {
    /// `Config::from_env()`, except that an unset `SOTUN_APPS_DIR` points at `self.apps_dir`.
    pub fn config_from_env(&self) -> Result<Config> {
        let mut cfg = Config::from_env()?;
        if std::env::var("SOTUN_APPS_DIR").map_or(true, |v| v.trim().is_empty()) {
            cfg.apps_dir = self.apps_dir.clone();
        }
        Ok(cfg)
    }

    /// A config for `validate`, which needs no database: the real one when `SOTUN_DATABASE_URL`
    /// is set, otherwise a placeholder (the pool is lazy and never connects).
    pub fn validate_config(&self) -> Result<Config> {
        if std::env::var_os("SOTUN_DATABASE_URL").is_some() {
            return self.config_from_env();
        }
        let placeholder = "postgres://validate:validate@127.0.0.1:1/validate".to_string();
        Ok(Config {
            database_url: placeholder.clone(),
            owner_database_url: placeholder,
            bind: "127.0.0.1:0".parse().expect("static address"),
            data_dir: std::env::temp_dir().join(format!("{}-validate", self.name)),
            apps_dir: self.apps_dir.clone(),
            env: sotun_core::RunEnv::Dev,
            public_url: "http://localhost".into(),
            trust_proxy: false,
            max_tenants_per_user: 0,
        })
    }

    /// Every YAML app with its policies, plus the rules of the Rust plugins.
    pub fn load_definitions(&self, cfg: &Config) -> Result<(Vec<AppDef>, PolicySet)> {
        let (apps, mut policies) = load_apps(&cfg.apps_dir)?;
        if self.forbid_wasm_plugins
            && let Some(a) = apps.iter().find(|a| !a.plugins.is_empty())
        {
            return Err(Error::new(500, "config.invalid").detail(format!(
                "app `{}` declares WASM plugins; {} extends apps with Rust plugins only",
                a.app, self.name
            )));
        }
        for p in &self.policies {
            let set = PolicySet::from_yaml(p.yaml, &p.file)?;
            if let Some(prefix) = &p.prefix {
                lint_prefix(prefix, &set, &p.file)?;
            }
            policies = policies.merge(set);
        }
        Ok((apps, policies))
    }

    /// The full kernel: system and files plugins, one engine plugin per YAML app, then `extend`.
    pub fn build_kernel(&self, cfg: &Config, pool: &PgPool) -> Result<Kernel> {
        self.build_kernel_for(cfg, pool, HostMode::Check)
    }

    /// [`Self::build_kernel`] for a given [`HostMode`].
    pub fn build_kernel_for(&self, cfg: &Config, pool: &PgPool, mode: HostMode) -> Result<Kernel> {
        let (apps, policies) = self.load_definitions(cfg)?;
        let store = PgStore::new(
            pool.clone(),
            cfg.owner_url().map(String::from),
            apps.clone(),
        );
        let files = Arc::new(sotun_files::FileService::from_config(
            sotun_files::FilesConfig::from_env(&cfg.data_dir)?,
        )?);
        let mut b = Kernel::builder()
            .plugin(SystemPlugin)
            .plugin(sotun_files::FilesPlugin {
                service: files.clone(),
            })
            .resource_arc(files)
            .resource(pool.clone())
            .resource(cfg.clone())
            .resource(StoreHandle(Arc::new(store)))
            .resource(policies.clone())
            .authorizer(policies)
            .resource(sotun_mcp::AppCatalog(apps.clone()));
        for app in apps {
            b = b.plugin(sotun_engine::AppPlugin::new(app));
        }
        (self.extend)(b, mode)?.build()
    }

    /// Load every app and build the whole kernel without a database (the pool is lazy and never
    /// used). Fails on any YAML, policy or plugin error and on a missing required capability.
    pub async fn validate(&self, cfg: &Config) -> Result<Value> {
        let (apps, _) = self.load_definitions(cfg)?;
        let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy(&cfg.database_url)?;
        let kernel = self.build_kernel(cfg, &pool)?;
        let missing: Vec<&str> = self
            .required_capabilities
            .iter()
            .map(String::as_str)
            .filter(|c| kernel.capability(c).is_none())
            .collect();
        if !missing.is_empty() {
            return Err(Error::internal().detail(format!(
                "required capabilities are not registered: {}",
                missing.join(", ")
            )));
        }
        Ok(json!({
            "apps": apps.iter().map(|a| a.app.clone()).collect::<Vec<_>>(),
            "plugins": kernel.manifests().len(),
            "capabilities": kernel.capabilities(Door::Internal).len(),
        }))
    }

    /// The store with the owner credential, for `migrate` and `provisioner`.
    async fn owner_store(&self, cfg: &Config) -> Result<PgStore> {
        let (apps, _) = self.load_definitions(cfg)?;
        let pool = sotun_db::connect(&cfg.database_url, 2).await?;
        Ok(PgStore::new(
            pool,
            Some(cfg.require_owner_url()?.to_string()),
            apps,
        ))
    }

    /// Like `sotun migrate`: platform migrations, then the app tables of every workspace that has
    /// a schema (drops only with `allow_destructive`), then the workspaces `serve` asked for.
    pub async fn migrate(
        &self,
        cfg: &Config,
        allow_destructive: bool,
        platform_only: bool,
    ) -> Result<Value> {
        let pool = sotun_db::connect(cfg.require_owner_url()?, 2).await?;
        sotun_db::migrate(&pool).await?;
        if platform_only {
            return Ok(json!({ "platform": "migrations applied" }));
        }
        let st = self.owner_store(cfg).await?;
        let mut tenants = vec![];
        for t in st.tenant_schemas().await? {
            let p = st.migrate_tenant(t, allow_destructive).await?;
            let count = |k: StepKind| p.steps.iter().filter(|s| s.kind == k).count();
            let destructive = count(StepKind::Destructive);
            tenants.push(json!({
                "tenant": t,
                "applied": count(StepKind::Safe) + if allow_destructive { destructive } else { 0 },
                "skipped_destructive": if allow_destructive { 0 } else { destructive },
            }));
        }
        let provisioned = st.run_provision_once().await?;
        Ok(json!({
            "platform": "migrations applied",
            "apps": { "tenants": tenants, "provisioned": provisioned },
        }))
    }

    /// Like `sotun provisioner`: create the workspace schemas `serve` asks for. `once` serves the
    /// open requests and returns; otherwise it listens until Ctrl-C or SIGTERM.
    pub async fn provisioner(&self, cfg: &Config, once: bool) -> Result<Value> {
        let st = self.owner_store(cfg).await?;
        if once {
            return Ok(json!({ "provisioned": st.run_provision_once().await? }));
        }
        st.provisioner_loop(crate::shutdown()).await?;
        Ok(Value::Null)
    }

    /// Connect, build, bind and serve until Ctrl-C or SIGTERM. Like `sotun serve`, the server
    /// drops the owner credential unless `SOTUN_SERVE_WITH_OWNER=1` (refused with `SOTUN_ENV=prod`).
    pub async fn serve(&self, cfg: Config) -> Result<()> {
        let with_owner = matches!(
            std::env::var("SOTUN_SERVE_WITH_OWNER").as_deref(),
            Ok("1" | "true" | "yes" | "on")
        );
        let cfg = crate::serve_config(cfg, with_owner)?;
        let limits = Limits::from_env();
        let pool = sotun_db::connect(&cfg.database_url, limits.db_pool_max).await?;
        let kernel = self.build_kernel_for(&cfg, &pool, HostMode::Serve)?;
        tracing::info!(
            capabilities = kernel.capabilities(Door::Internal).len(),
            plugins = kernel.manifests().len(),
            "kernel built"
        );
        let (apps, _) = self.load_definitions(&cfg)?;
        if let Some(smtp) = sotun_notify::config::ChannelsConfig::from_env()?.smtp {
            let tr = Arc::new(sotun_notify::email::SmtpTransport::new(
                &smtp.url, &smtp.from,
            )?);
            sotun_auth::codes::set_mailer(Arc::new(move |to, subject, body| {
                let tr = tr.clone();
                Box::pin(async move {
                    use sotun_notify::email::MailTransport as _;
                    tr.send(&sotun_notify::email::Mail {
                        to: vec![to],
                        subject,
                        body,
                    })
                    .await
                })
            }));
        }
        let mut notifiers: Vec<Arc<dyn sotun_notify::Notifier>> =
            vec![Arc::new(sotun_notify::LogNotifier)];
        notifiers.extend(sotun_notify::config::ChannelsConfig::from_env()?.build(&pool)?);
        let _background = sotun_engine::spawn_background(
            &kernel,
            &pool,
            apps,
            notifiers,
            sotun_jobs::Worker::new(pool.clone()),
        );
        let mcp = sotun_mcp::McpServer::new(kernel.clone());
        let state = AppState {
            pool,
            cfg: cfg.clone(),
            kernel,
            mcp,
        };
        let listener = tokio::net::TcpListener::bind(cfg.bind)
            .await
            .map_err(|e| Error::unavailable().detail(format!("bind {}: {e}", cfg.bind)))?;
        tracing::info!(bind = %cfg.bind, app = self.name, "listening");
        axum::serve(
            listener,
            router_with(state, limits)
                .into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(crate::shutdown())
        .await
        .map_err(|e| Error::internal().detail(e.to_string()))
    }
}

fn lint_prefix(prefix: &str, set: &PolicySet, file: &str) -> Result<()> {
    let mut errs = vec![];
    for (kind, rules) in [("permit", &set.permit), ("forbid", &set.forbid)] {
        for (i, r) in rules.iter().enumerate() {
            for pat in &r.capabilities {
                if pat.split('.').next() != Some(prefix) {
                    errs.push(FieldError::new(
                        format!("{file}/{kind}/{i}/capabilities"),
                        "policy.foreign_capability",
                        format!("`{pat}` is not a capability of the `{prefix}` plugin"),
                    ));
                }
            }
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(Error::validation(errs))
    }
}
