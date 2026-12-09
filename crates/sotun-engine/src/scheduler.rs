//! Background work of the engine: scheduled jobs and notification delivery.
//!
//! * **Scheduler**: every [`TICK`] it looks at each app's enabled `jobs/*.yaml` entry and, for every
//!   tenant with data, queues one `engine.job.run` row for the most recent cron slot of the last
//!   [`LOOKBACK_MIN`] minutes, unless that slot was queued already (an advisory lock plus a lookup
//!   in `sotun.jobs` make this safe with several server processes and across restarts). Each
//!   process remembers the slots it has seen queued, so a slot is checked in the database once,
//!   not on every tick while it stays due.
//! * **`engine.job.run`**: runs the job's capability as the system (an operator principal of the
//!   job's tenant, door `Internal`). A failing capability makes the job retry with back-off.
//! * **`notify.deliver`**: sends a queued notification through the registered `Notifier` of its
//!   channel.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use sotun_jobs::{Job, Worker, enqueue_tx, job_handler};
use sotun_kernel::{Ctx, Door, Kernel};
use sotun_model::{AppDef, Cron, JobDef};
use sotun_notify::{Notification, Notifier};
use sotun_store::StoreHandle;
use sotun_types::{Error, Result};
use sqlx::PgPool;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::common::system_principal;

/// Job kind of one scheduled run.
pub const RUN_KIND: &str = "engine.job.run";
/// Job kind of one outbound notification.
pub const DELIVER_KIND: &str = "notify.deliver";
/// How often the scheduler looks at the clock.
const TICK: Duration = Duration::from_secs(30);
/// How far back a missed cron slot is still run (server restarts, slow ticks).
const LOOKBACK_MIN: u32 = 10;

struct Entry {
    app: String,
    key: String,
    def: JobDef,
    cron: Cron,
}

fn entries(apps: &[AppDef]) -> Vec<Entry> {
    let mut out = vec![];
    for app in apps {
        for (key, def) in &app.jobs {
            if !def.enabled {
                continue;
            }
            match Cron::parse(&def.schedule) {
                Ok(cron) => {
                    let cron = match def
                        .utc_offset
                        .as_deref()
                        .map(sotun_model::cron::parse_offset)
                    {
                        Some(Ok(o)) => cron.with_offset(o),
                        Some(Err(e)) => {
                            tracing::warn!(app = %app.app, job = %key, error = %e, "scheduled job skipped: bad utc_offset");
                            continue;
                        }
                        None => cron,
                    };
                    out.push(Entry {
                        app: app.app.clone(),
                        key: key.clone(),
                        def: def.clone(),
                        cron,
                    })
                }
                Err(e) => {
                    tracing::warn!(app = %app.app, job = %key, error = %e, "scheduled job skipped: bad schedule")
                }
            }
        }
    }
    out
}

async fn queue(pool: &PgPool, tenant: Uuid, e: &Entry, slot: &str) -> Result<bool> {
    let mut tx = sotun_db::begin_scoped(pool, None, Some(tenant)).await?;
    let lock = format!("{RUN_KIND}:{tenant}:{}:{}:{slot}", e.app, e.key);
    sqlx::query("select pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(&lock)
        .execute(tx.conn())
        .await?;
    let exists: bool = sqlx::query_scalar(
        "select exists(select 1 from sotun.jobs where kind = $1 and tenant_id = $2 and payload->>'app' = $3 and payload->>'job' = $4 and payload->>'slot' = $5)",
    )
    .bind(RUN_KIND)
    .bind(tenant)
    .bind(&e.app)
    .bind(&e.key)
    .bind(slot)
    .fetch_one(tx.conn())
    .await?;
    if !exists {
        enqueue_tx(
            &mut tx,
            RUN_KIND,
            json!({ "app": e.app, "job": e.key, "slot": slot }),
            None,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(!exists)
}

/// The (tenant, entry index, slot) triples this process knows are queued.
type Seen = HashSet<(Uuid, usize, String)>;

async fn tick(pool: &PgPool, store: &StoreHandle, entries: &[Entry], seen: &mut Seen) {
    let now = OffsetDateTime::now_utc();
    let due: Vec<(usize, &Entry, String)> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            e.cron
                .latest_slot(now, LOOKBACK_MIN)
                .and_then(|s| s.format(&Rfc3339).ok())
                .map(|s| (i, e, s))
        })
        .collect();
    // forget slots that are no longer due, so the memo stays as small as the due set (PER-1)
    seen.retain(|(_, i, slot)| due.iter().any(|(j, _, s)| j == i && s == slot));
    if due.is_empty() {
        return;
    }
    let tenants = match store.tenants().await {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(error = %e, "scheduler: cannot list tenants");
            return;
        }
    };
    for tenant in tenants {
        for (i, e, slot) in &due {
            let key = (tenant, *i, slot.clone());
            if seen.contains(&key) {
                continue;
            }
            match queue(pool, tenant, e, slot).await {
                Ok(true) => {
                    seen.insert(key);
                    tracing::info!(app = %e.app, job = %e.key, %tenant, slot = %slot, "scheduled job queued")
                }
                Ok(false) => {
                    seen.insert(key);
                }
                Err(err) => {
                    tracing::warn!(app = %e.app, job = %e.key, %tenant, error = %err, "scheduler: cannot queue job")
                }
            }
        }
    }
}

/// Run one queued `engine.job.run`.
async fn run_job(
    kernel: Kernel,
    defs: Arc<HashMap<(String, String), JobDef>>,
    job: Job,
) -> Result<()> {
    let name = |k: &str| {
        job.payload
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let (app, key) = (name("app"), name("job"));
    let Some(def) = defs.get(&(app.clone(), key.clone())) else {
        // the definition was removed or disabled since the run was queued: nothing to do
        tracing::warn!(%app, job = %key, "scheduled job no longer defined; dropped");
        return Ok(());
    };
    let ctx = Ctx::new(&kernel, system_principal(job.tenant_id), Door::Internal);
    kernel
        .execute(ctx, &def.capability, def.input.clone())
        .await
        .map(|_| ())
}

/// Send one queued notification.
async fn deliver_job(notifiers: Arc<HashMap<String, Arc<dyn Notifier>>>, job: Job) -> Result<()> {
    let p = &job.payload;
    let s = |k: &str| {
        p.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let uuid = |k: &str| {
        p.get(k)
            .and_then(Value::as_str)
            .and_then(|v| Uuid::parse_str(v).ok())
    };
    let channel = s("channel");
    let Some(notifier) = notifiers.get(&channel) else {
        return Err(
            Error::internal().detail(format!(
                "no notifier is registered for channel `{channel}` (email and webhook stay off until SOTUN_SMTP_* / SOTUN_WEBHOOK_* are set)"
            ))
        );
    };
    let n = Notification {
        // Stable across retries (the job id, or one the producer stored), so a receiver that
        // dedupes on the id drops a re-sent delivery (COR-4).
        id: uuid("id").unwrap_or(job.id),
        tenant_id: uuid("tenant_id")
            .or(job.tenant_id)
            .ok_or_else(|| Error::internal().detail("a queued notification has no tenant"))?,
        user_id: uuid("user_id"),
        channel,
        title: s("title"),
        body: s("body"),
        data: p.get("data").cloned().unwrap_or(Value::Null),
        read_at: None,
        created_at: OffsetDateTime::now_utc(),
    };
    notifier.send(&n).await
}

/// Start the job worker (with the engine's handlers added) and the cron scheduler. Returns the
/// task handles; they run until the process exits.
pub fn spawn_background(
    kernel: &Kernel,
    pool: &PgPool,
    apps: Vec<AppDef>,
    notifiers: Vec<Arc<dyn Notifier>>,
    worker: Worker,
) -> Vec<JoinHandle<()>> {
    let list = entries(&apps);
    let defs: Arc<HashMap<(String, String), JobDef>> = Arc::new(
        list.iter()
            .map(|e| ((e.app.clone(), e.key.clone()), e.def.clone()))
            .collect(),
    );
    let by_channel: Arc<HashMap<String, Arc<dyn Notifier>>> = Arc::new(
        notifiers
            .into_iter()
            .map(|n| (n.channel().to_string(), n))
            .collect(),
    );

    let k = kernel.clone();
    let worker = worker
        .handle(
            RUN_KIND,
            job_handler(move |_pool, job| run_job(k.clone(), defs.clone(), job)),
        )
        .handle(
            DELIVER_KIND,
            job_handler(move |_pool, job| deliver_job(by_channel.clone(), job)),
        );
    let mut handles = vec![worker.spawn()];

    if !list.is_empty() {
        match kernel.resource::<StoreHandle>() {
            Ok(store) => {
                let pool = pool.clone();
                handles.push(tokio::spawn(async move {
                    let mut seen = Seen::new();
                    loop {
                        tick(&pool, &store, &list, &mut seen).await;
                        tokio::time::sleep(TICK).await;
                    }
                }));
            }
            Err(e) => tracing::error!(error = %e, "scheduler not started"),
        }
    }
    handles
}
