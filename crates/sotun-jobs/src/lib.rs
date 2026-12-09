//! # sotun-jobs
//!
//! Durable jobs in `sotun.jobs`. Producers call [`enqueue`] (ideally inside their own
//! transaction via [`enqueue_tx`], so the job exists only if the change commits). One or more
//! [`Worker`]s claim due jobs with `FOR UPDATE SKIP LOCKED`, run the handler registered for the
//! job `kind`, and mark them `done`, or re-queue with exponential backoff until `max_attempts`,
//! then `failed`. A handler runs in its own task, so a panic fails that one job (retried with
//! backoff) instead of killing the worker; it also has a 10 minute time limit, after which the
//! task is aborted (never left running next to its retry). Jobs stuck in `running` for 15 minutes
//! (crashed process) are re-queued, or failed once they used all their attempts, at startup and
//! then every minute. Finished jobs and expired sessions are purged after [`RETENTION_DAYS`].
//!
//! A handler may report progress and a result ([`api::set_progress`], [`api::set_result`]) and is
//! stopped when the job is cancelled ([`api::cancel`]); a kind can have its own time limit
//! ([`Worker::handle_with_timeout`]). Kinds without a server handler are claimed by remote
//! runners ([`api::claim_remote`]).
//!
//! Kinds are namespaced like capabilities: `<owner>.<name>` (`notify.email`, `crm.reindex`).

pub mod api;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::Value;
use sotun_types::{Error, Result};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
pub struct Job {
    pub id: Uuid,
    pub tenant_id: Option<Uuid>,
    pub kind: String,
    pub payload: Value,
    pub attempts: i32,
    pub max_attempts: i32,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Job {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("id")?,
            tenant_id: row.try_get("tenant_id")?,
            kind: row.try_get("kind")?,
            payload: row.try_get("payload")?,
            attempts: row.try_get("attempts")?,
            max_attempts: row.try_get("max_attempts")?,
        })
    }
}

pub type JobHandler = Arc<dyn Fn(PgPool, Job) -> BoxFuture<'static, Result<()>> + Send + Sync>;

/// Wrap an async fn as a [`JobHandler`].
pub fn job_handler<F, Fut>(f: F) -> JobHandler
where
    F: Fn(PgPool, Job) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<()>> + Send + 'static,
{
    Arc::new(move |pool, job| Box::pin(f(pool, job)))
}

/// Enqueue on the pool (own transaction).
pub async fn enqueue(
    pool: &PgPool,
    tenant_id: Option<Uuid>,
    kind: &str,
    payload: Value,
    run_at: Option<OffsetDateTime>,
) -> Result<Uuid> {
    let mut tx = sotun_db::begin_scoped(pool, None, tenant_id).await?;
    let id = enqueue_tx(&mut tx, kind, payload, run_at).await?;
    tx.commit().await?;
    Ok(id)
}

/// Enqueue inside an existing scoped transaction (tenant taken from the transaction scope).
pub async fn enqueue_tx(
    tx: &mut sotun_db::Tx,
    kind: &str,
    payload: Value,
    run_at: Option<OffsetDateTime>,
) -> Result<Uuid> {
    let id = Uuid::now_v7();
    sqlx::query("insert into sotun.jobs (id, tenant_id, kind, payload, run_at) values ($1, $2, $3, $4, coalesce($5, now()))")
        .bind(id)
        .bind(tx.tenant_id)
        .bind(kind)
        .bind(payload)
        .bind(run_at)
        .execute(tx.conn())
        .await?;
    Ok(id)
}

/// A handler running longer than this fails the attempt (kept below the stale-job recovery age).
const HANDLER_TIMEOUT: Duration = Duration::from_secs(600);
/// How often a running handler's job is checked for a cancel request and its lock refreshed.
const WATCH_EVERY: Duration = Duration::from_secs(2);
/// How often `spawn` re-queues jobs left `running` by a crashed process.
const RECOVER_EVERY: Duration = Duration::from_secs(60);
/// How often `spawn` purges finished jobs and expired sessions.
const PURGE_EVERY: Duration = Duration::from_secs(3600);
/// Done and failed jobs are kept this many days, then purged.
pub const RETENTION_DAYS: i32 = 14;

pub struct Worker {
    pool: PgPool,
    handlers: HashMap<String, JobHandler>,
    poll: Duration,
    handler_timeout: Duration,
    timeouts: HashMap<String, Duration>,
    watch: Duration,
}

impl Worker {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            handlers: HashMap::new(),
            poll: Duration::from_secs(2),
            handler_timeout: HANDLER_TIMEOUT,
            timeouts: HashMap::new(),
            watch: WATCH_EVERY,
        }
    }
    pub fn handle(mut self, kind: &str, h: JobHandler) -> Self {
        self.handlers.insert(kind.to_string(), h);
        self
    }
    pub fn poll_every(mut self, d: Duration) -> Self {
        self.poll = d;
        self
    }
    /// Override the per-attempt time limit (default 10 minutes; tests use a short one).
    pub fn handler_timeout(mut self, d: Duration) -> Self {
        self.handler_timeout = d;
        self
    }
    /// Like [`Worker::handle`] with its own per-attempt time limit for this kind (long pipelines).
    pub fn handle_with_timeout(mut self, kind: &str, h: JobHandler, limit: Duration) -> Self {
        self.timeouts.insert(kind.to_string(), limit);
        self.handle(kind, h)
    }
    /// How often a running job is checked for a cancel request (default 2 s; tests use less).
    pub fn watch_every(mut self, d: Duration) -> Self {
        self.watch = d;
        self
    }
    pub fn kinds(&self) -> Vec<&str> {
        self.handlers.keys().map(|s| s.as_str()).collect()
    }

    /// Claim and run one due job. `Ok(false)` when nothing was due.
    pub async fn run_once(&self) -> Result<bool> {
        let kinds: Vec<String> = self.handlers.keys().cloned().collect();
        let job: Option<Job> = sqlx::query_as(
            "update sotun.jobs set status = 'running', locked_at = now(), attempts = attempts + 1
             where id = (select id from sotun.jobs where status = 'queued' and run_at <= now() and kind = any($1)
                         order by run_at for update skip locked limit 1)
             returning id, tenant_id, kind, payload, attempts, max_attempts",
        )
        .bind(&kinds)
        .fetch_optional(&self.pool)
        .await?;
        let Some(job) = job else { return Ok(false) };
        let h = self
            .handlers
            .get(&job.kind)
            .cloned()
            .ok_or_else(Error::internal)?;
        let (id, attempts, max) = (job.id, job.attempts, job.max_attempts);
        let kind = job.kind.clone();
        let fut = h(self.pool.clone(), job);
        // Own task: a panicking handler must not unwind through (and kill) the worker loop.
        let mut task = tokio::spawn(fut);
        let limit = self
            .timeouts
            .get(&kind)
            .copied()
            .unwrap_or(self.handler_timeout);
        let deadline = tokio::time::Instant::now() + limit;
        let mut ticker = tokio::time::interval(self.watch);
        ticker.tick().await;
        let outcome = loop {
            tokio::select! {
                res = &mut task => break match res {
                    Ok(r) => r,
                    Err(join) => {
                        tracing::error!(job = %id, panic = join.is_panic(), "job handler aborted");
                        Err(Error::internal().detail("job handler panicked"))
                    }
                },
                _ = tokio::time::sleep_until(deadline) => {
                    // Dropping a JoinHandle only detaches the task: abort it and wait until it is gone,
                    // so the retry never runs next to a still-running first attempt (COR-1).
                    task.abort();
                    let _ = task.await;
                    break Err(Error::internal().detail("job handler timed out"));
                }
                _ = ticker.tick() => {
                    let flag: Result<Option<bool>, _> = sqlx::query_scalar(
                        "update sotun.jobs set locked_at = now() where id = $1 returning cancel_requested",
                    )
                    .bind(id)
                    .fetch_optional(&self.pool)
                    .await;
                    if matches!(flag, Ok(Some(true))) {
                        task.abort();
                        let _ = task.await;
                        break Err(Error::internal().detail("job cancelled"));
                    }
                }
            }
        };
        match outcome {
            Ok(()) => {
                sqlx::query("update sotun.jobs set status = 'done', progress = 100, finished_at = now(), last_error = null where id = $1")
                    .bind(id)
                    .execute(&self.pool)
                    .await?;
            }
            Err(e) => {
                tracing::warn!(job = %id, attempts, error = %e, "job failed");
                let backoff = 2_i64.pow(attempts.clamp(0, 12) as u32) * 5;
                sqlx::query(
                    "update sotun.jobs set status = case when cancel_requested then 'cancelled'
                         when attempts >= $2 then 'failed' else 'queued' end,
                       run_at = now() + make_interval(secs => $3), last_error = $4,
                       finished_at = case when cancel_requested or attempts >= $2 then now() end
                     where id = $1",
                )
                .bind(id)
                .bind(max)
                .bind(backoff as f64)
                .bind(e.to_string())
                .execute(&self.pool)
                .await?;
            }
        }
        Ok(true)
    }

    /// Re-queue jobs left `running` by a crashed worker. The lost run counts as an attempt (it was
    /// counted at claim time), so a job that keeps killing its worker ends `failed` at
    /// `max_attempts` instead of looping forever (COR-2).
    pub async fn recover_stale(&self) -> Result<u64> {
        Ok(sqlx::query(
            "update sotun.jobs set status = case when attempts >= max_attempts then 'failed' else 'queued' end,
               last_error = 'worker lost (job left running)',
               finished_at = case when attempts >= max_attempts then now() end
             where status = 'running' and locked_at < now() - interval '15 minutes'",
        )
        .execute(&self.pool)
        .await?
        .rows_affected())
    }

    /// Delete done and failed jobs finished more than [`RETENTION_DAYS`] ago and expired
    /// sessions (PER-9). Returns the number of jobs and sessions removed.
    pub async fn purge(&self) -> Result<(u64, u64)> {
        let jobs = sqlx::query(
            "delete from sotun.jobs where status in ('done', 'failed')
               and finished_at < now() - make_interval(days => $1)",
        )
        .bind(RETENTION_DAYS)
        .execute(&self.pool)
        .await?
        .rows_affected();
        let sessions = sqlx::query("delete from sotun.sessions where expires_at < now()")
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok((jobs, sessions))
    }

    /// Run forever on the tokio runtime.
    pub fn spawn(self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut last_recover = None::<std::time::Instant>;
            let mut last_purge = None::<std::time::Instant>;
            loop {
                if last_purge.is_none_or(|t| t.elapsed() >= PURGE_EVERY) {
                    last_purge = Some(std::time::Instant::now());
                    match self.purge().await {
                        Ok((0, 0)) => {}
                        Ok((jobs, sessions)) => {
                            tracing::info!(
                                jobs,
                                sessions,
                                "purged finished jobs and expired sessions"
                            )
                        }
                        Err(e) => tracing::error!(error = %e, "job/session purge failed"),
                    }
                }
                if last_recover.is_none_or(|t| t.elapsed() >= RECOVER_EVERY) {
                    last_recover = Some(std::time::Instant::now());
                    match self.recover_stale().await {
                        Ok(0) => {}
                        Ok(n) => tracing::warn!(jobs = n, "re-queued stale running jobs"),
                        Err(e) => tracing::error!(error = %e, "stale job recovery failed"),
                    }
                }
                match self.run_once().await {
                    Ok(true) => continue,
                    Ok(false) => tokio::time::sleep(self.poll).await,
                    Err(e) => {
                        tracing::error!(error = %e, "job worker error");
                        tokio::time::sleep(self.poll * 5).await;
                    }
                }
            }
        })
    }
}
