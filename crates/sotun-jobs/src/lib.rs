//! # sotun-jobs
//!
//! Durable jobs in `sotun.jobs`. Producers call [`enqueue`] (ideally inside their own
//! transaction via [`enqueue_tx`], so the job exists only if the change commits). One or more
//! [`Worker`]s claim due jobs with `FOR UPDATE SKIP LOCKED`, run the handler registered for the
//! job `kind`, and mark them `done`, or re-queue with exponential backoff until `max_attempts`,
//! then `failed`. A handler runs in its own task, so a panic fails that one job (retried with
//! backoff) instead of killing the worker; it also has a 10 minute time limit. Jobs stuck in
//! `running` for 15 minutes (crashed process) are re-queued, at startup and then every minute.
//!
//! Kinds are namespaced like capabilities: `<owner>.<name>` (`notify.email`, `crm.reindex`).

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

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Job {
    pub id: Uuid,
    pub tenant_id: Option<Uuid>,
    pub kind: String,
    pub payload: Value,
    pub attempts: i32,
    pub max_attempts: i32,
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
/// How often `spawn` re-queues jobs left `running` by a crashed process.
const RECOVER_EVERY: Duration = Duration::from_secs(60);

pub struct Worker {
    pool: PgPool,
    handlers: HashMap<String, JobHandler>,
    poll: Duration,
}

impl Worker {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            handlers: HashMap::new(),
            poll: Duration::from_secs(2),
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
        let fut = h(self.pool.clone(), job);
        // Own task: a panicking handler must not unwind through (and kill) the worker loop.
        let outcome = match tokio::time::timeout(HANDLER_TIMEOUT, tokio::spawn(fut)).await {
            Ok(Ok(r)) => r,
            Ok(Err(join)) => {
                tracing::error!(job = %id, panic = join.is_panic(), "job handler aborted");
                Err(Error::internal().detail("job handler panicked"))
            }
            Err(_) => Err(Error::internal().detail("job handler timed out")),
        };
        match outcome {
            Ok(()) => {
                sqlx::query("update sotun.jobs set status = 'done', finished_at = now(), last_error = null where id = $1")
                    .bind(id)
                    .execute(&self.pool)
                    .await?;
            }
            Err(e) => {
                tracing::warn!(job = %id, attempts, error = %e, "job failed");
                let backoff = 2_i64.pow(attempts.clamp(0, 12) as u32) * 5;
                sqlx::query(
                    "update sotun.jobs set status = case when attempts >= $2 then 'failed' else 'queued' end,
                       run_at = now() + make_interval(secs => $3), last_error = $4,
                       finished_at = case when attempts >= $2 then now() end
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

    /// Re-queue jobs left `running` by a crashed worker.
    pub async fn recover_stale(&self) -> Result<u64> {
        Ok(sqlx::query("update sotun.jobs set status = 'queued' where status = 'running' and locked_at < now() - interval '15 minutes'")
            .execute(&self.pool)
            .await?
            .rows_affected())
    }

    /// Run forever on the tokio runtime.
    pub fn spawn(self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut last_recover = None::<std::time::Instant>;
            loop {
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
