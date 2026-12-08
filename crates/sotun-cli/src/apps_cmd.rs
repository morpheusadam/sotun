//! App commands of the CLI (M2): `new`, `plan`, `migrate` for app tables. Kept apart from
//! `main.rs` so later milestones add their own modules next to it.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sotun_core::Config;
use sotun_store::{PgStore, plan_fresh};
use sotun_types::{Error, FieldError, Result};
use uuid::Uuid;

/// Apps folder: `--dir`, else `SOTUN_APPS_DIR`, else `./apps`.
pub fn apps_dir(dir: Option<PathBuf>) -> PathBuf {
    dir.unwrap_or_else(|| {
        Config::from_env()
            .map(|c| c.apps_dir)
            .unwrap_or_else(|_| PathBuf::from("apps"))
    })
}

fn tenant_arg(t: Option<&str>) -> Result<Option<Uuid>> {
    match t {
        None => Ok(None),
        Some(s) => Uuid::parse_str(s.trim()).map(Some).map_err(|_| {
            Error::validation(vec![
                FieldError::new("--tenant", "validation.format", "the tenant id is a UUID")
                    .hint("slugs are not accepted here; use the `id` of the workspace"),
            ])
        }),
    }
}

fn title_of(key: &str) -> String {
    let mut s = key.replace('_', " ");
    if let Some(c) = s.get_mut(0..1) {
        c.make_ascii_uppercase();
    }
    s
}

/// `sotun new <app>`: write a small, valid app folder and check it loads.
pub fn scaffold(app: &str, dir: &Path) -> Result<Value> {
    if !sotun_types::is_valid_key(app) {
        return Err(Error::validation(vec![
            FieldError::new(
                "app",
                "definition.bad_key",
                format!("`{app}` is not a valid app key"),
            )
            .hint("lower snake_case, e.g. `crm` or `field_service`"),
        ]));
    }
    let root = dir.join(app);
    if root.exists() {
        return Err(
            Error::conflict("scaffold.exists").detail(format!("{} already exists", root.display()))
        );
    }
    let title = title_of(app);
    let files: [(&str, String); 3] = [
        ("app.yaml", format!("app: {app}\nversion: 0.1.0\ntitle: {title}\n")),
        (
            "models/item.yaml",
            "title: Item\ntitle_plural: Items\ndisplay: name\nfields:\n  name: { type: string, required: true, max: 200 }\n  status: { type: enum, values: [open, done], default: open }\n  due_on: { type: date }\n  notes: { type: text }\nsort: [-created_at]\n".to_string(),
        ),
        (
            "policies.yaml",
            format!("# Workspace owners and admins can do everything; members get the rules below.\npermit:\n  - roles: [member]\n    capabilities: [\"{app}.*.list\", \"{app}.*.get\", \"{app}.*.create\", \"{app}.*.update\"]\n"),
        ),
    ];
    let io =
        |e: std::io::Error| Error::internal().detail(format!("writing {}: {e}", root.display()));
    std::fs::create_dir_all(root.join("models")).map_err(io)?;
    for (name, body) in &files {
        std::fs::write(root.join(name), body).map_err(io)?;
    }
    let def = sotun_model::load_app(&root)?;
    sotun_model::validate_app(&def, &root.display().to_string())?;
    Ok(
        json!({ "created": files.iter().map(|(n, _)| format!("{}/{n}", root.display())).collect::<Vec<_>>(), "next": ["sotun validate", "sotun plan --fresh", "sotun migrate --tenant <workspace uuid>"] }),
    )
}

async fn store(cfg: &Config) -> Result<PgStore> {
    let (apps, _) = sotun_server::load_apps(&cfg.apps_dir)?;
    let pool = sotun_db::connect(&cfg.database_url, 2).await?;
    Ok(PgStore::new(
        pool,
        Some(cfg.require_owner_url()?.to_string()),
        apps,
    ))
}

async fn targets(st: &PgStore, tenant: Option<Uuid>) -> Result<Vec<Uuid>> {
    match tenant {
        Some(t) => Ok(vec![t]),
        None => st.tenant_schemas().await,
    }
}

/// `sotun plan`: the DDL each tenant would get. `--fresh` shows a brand-new tenant without a
/// database; otherwise the plan is computed against the live schema and rolled back.
pub async fn plan(tenant: Option<&str>, fresh: bool, as_json: bool) -> Result<Value> {
    let tenant = tenant_arg(tenant)?;
    let cfg = Config::from_env();
    if fresh {
        let apps = match &cfg {
            Ok(c) => sotun_server::load_apps(&c.apps_dir)?.0,
            Err(_) => sotun_server::load_apps(&apps_dir(None))?.0,
        };
        let plan = plan_fresh(&sotun_store::Catalog::new(apps))?;
        return Ok(if as_json {
            serde_json::to_value(&plan).unwrap_or_default()
        } else {
            Value::String(plan.render())
        });
    }
    let cfg = cfg?;
    let st = store(&cfg).await?;
    let mut out = vec![];
    for t in targets(&st, tenant).await? {
        let p = st.plan_tenant(t).await?;
        out.push((t, p));
    }
    if as_json {
        return Ok(json!(
            out.iter()
                .map(|(t, p)| json!({ "tenant": t, "empty": p.is_empty(), "plan": p }))
                .collect::<Vec<_>>()
        ));
    }
    if out.is_empty() {
        return Ok(json!(
            "no tenant has a model schema yet; use `sotun plan --fresh` or `--tenant <uuid>`"
        ));
    }
    Ok(Value::String(
        out.iter()
            .map(|(t, p)| {
                format!(
                    "-- tenant {t}{}\n{}",
                    if p.is_empty() { " (up to date)" } else { "" },
                    p.render()
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
    ))
}

/// `sotun migrate` (app part): create or update the model schema of one tenant, or of every
/// tenant that already has one. Destructive steps (drops) run only with `--allow-destructive`.
pub async fn migrate(tenant: Option<&str>, allow_destructive: bool) -> Result<Value> {
    let tenant = tenant_arg(tenant)?;
    let cfg = Config::from_env()?;
    let st = store(&cfg).await?;
    let mut out = vec![];
    for t in targets(&st, tenant).await? {
        let p = st.migrate_tenant(t, allow_destructive).await?;
        let skipped = p
            .steps
            .iter()
            .filter(|s| s.kind == sotun_store::StepKind::Destructive)
            .count();
        out.push(json!({
            "tenant": t,
            "applied": p.steps.iter().filter(|s| s.kind == sotun_store::StepKind::Safe).count() + if allow_destructive { skipped } else { 0 },
            "skipped_destructive": if allow_destructive { 0 } else { skipped },
        }));
    }
    // Workspaces that `serve` filed a request for (it holds no owner credential) and that have no
    // schema yet: create them now and clear the requests.
    let mut provisioned = vec![];
    if tenant.is_none() {
        provisioned = st.run_provision_once().await?;
    }
    Ok(json!({ "tenants": out, "provisioned": provisioned }))
}

/// `sotun provisioner`: the owner-role process that creates tenant schemas for `serve`. It
/// LISTENs on `sotun_provision` (plus a 10 s scan) and applies a non-destructive migration per
/// request. `--once` serves what is queued and exits.
pub async fn provisioner(once: bool) -> Result<Value> {
    let cfg = Config::from_env()?;
    let st = store(&cfg).await?;
    if once {
        let done = st.run_provision_once().await?;
        return Ok(json!({ "provisioned": done }));
    }
    st.provisioner_loop(sotun_server::shutdown()).await?;
    Ok(Value::Null)
}
