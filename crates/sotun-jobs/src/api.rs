//! Tenant-scoped job views and the remote-runner protocol (D-JOBS-API, D-JOBS-RUNNER).
//!
//! A *remote* job is one whose kind no server [`crate::Worker`] handles: a runner on another
//! machine (the owner's PC with a CLI, a GPU or local keys) claims it over HTTP through the
//! `sotun.job.*` capabilities, reports progress with heartbeats (which also keep it from being
//! recovered as stale) and finishes it with a result or an error.

use serde_json::Value;
use sotun_types::{Error, Result};
use sqlx::PgPool;
use uuid::Uuid;

use crate::Job;

macro_rules! view {
    () => {
        "jsonb_build_object('id', id, 'kind', kind, 'status', status, 'progress', progress,
    'progress_note', progress_note, 'attempts', attempts, 'max_attempts', max_attempts,
    'cancel_requested', cancel_requested, 'runner', runner, 'last_error', last_error,
    'created_at', created_at, 'run_at', run_at, 'finished_at', finished_at)"
    };
}

/// One job of the tenant with payload and result.
pub async fn get(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<Value> {
    let row: Option<Value> = sqlx::query_scalar(concat!(
        "select ",
        view!(),
        " || jsonb_build_object('payload', payload, 'result', result)
         from sotun.jobs where id = $1 and tenant_id = $2"
    ))
    .bind(id)
    .bind(tenant)
    .fetch_optional(pool)
    .await?;
    row.ok_or_else(|| Error::not_found("job.not_found"))
}

/// Newest jobs of the tenant (no payload), optionally one status and/or a kind prefix.
pub async fn list(
    pool: &PgPool,
    tenant: Uuid,
    status: Option<&str>,
    kind_prefix: Option<&str>,
    limit: i64,
) -> Result<Vec<Value>> {
    Ok(sqlx::query_scalar(concat!(
        "select ",
        view!(),
        " from sotun.jobs where tenant_id = $1
           and ($2::text is null or status = $2)
           and ($3::text is null or starts_with(kind, $3))
         order by created_at desc, id desc limit $4"
    ))
    .bind(tenant)
    .bind(status)
    .bind(kind_prefix)
    .bind(limit.clamp(1, 200))
    .fetch_all(pool)
    .await?)
}

/// Cancel a job: a queued one ends `cancelled` now; a running one is flagged and its handler or
/// runner stops at the next check (the server worker polls, runners see it in a heartbeat).
/// Returns the status after the call (`cancelled`, `running`, or the finished status unchanged).
pub async fn cancel(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<String> {
    let status: Option<String> = sqlx::query_scalar(
        "update sotun.jobs set
           status = case when status = 'queued' then 'cancelled' else status end,
           finished_at = case when status = 'queued' then now() else finished_at end,
           cancel_requested = case when status in ('queued','running') then true else cancel_requested end
         where id = $1 and tenant_id = $2 returning status",
    )
    .bind(id)
    .bind(tenant)
    .fetch_optional(pool)
    .await?;
    status.ok_or_else(|| Error::not_found("job.not_found"))
}

/// Report progress (0..=100) and an optional note. Returns whether a cancel was requested.
/// Also refreshes `locked_at`, so a long job is not recovered as stale while it reports.
pub async fn set_progress(
    pool: &PgPool,
    id: Uuid,
    progress: i32,
    note: Option<&str>,
) -> Result<bool> {
    let flag: Option<bool> = sqlx::query_scalar(
        "update sotun.jobs set progress = $2, progress_note = coalesce($3, progress_note), locked_at = now()
         where id = $1 and status = 'running' returning cancel_requested",
    )
    .bind(id)
    .bind(progress.clamp(0, 100))
    .bind(note)
    .fetch_optional(pool)
    .await?;
    Ok(flag.unwrap_or(true))
}

/// Store the result of a running job (a handler calls this before it returns `Ok`).
pub async fn set_result(pool: &PgPool, id: Uuid, result: Value) -> Result<()> {
    sqlx::query("update sotun.jobs set result = $2 where id = $1")
        .bind(id)
        .bind(result)
        .execute(pool)
        .await?;
    Ok(())
}

/// Claim the oldest due job of the tenant whose kind is in `kinds` for a remote runner.
pub async fn claim_remote(
    pool: &PgPool,
    tenant: Uuid,
    kinds: &[String],
    runner: &str,
) -> Result<Option<Job>> {
    Ok(sqlx::query_as(
        "update sotun.jobs set status = 'running', locked_at = now(), attempts = attempts + 1,
           runner = $3, progress = 0, progress_note = null
         where id = (select id from sotun.jobs where status = 'queued' and run_at <= now()
                       and tenant_id = $1 and kind = any($2)
                     order by run_at for update skip locked limit 1)
         returning id, tenant_id, kind, payload, attempts, max_attempts",
    )
    .bind(tenant)
    .bind(kinds)
    .bind(runner)
    .fetch_optional(pool)
    .await?)
}

/// A remote runner finished: store the result and mark the job `done`.
pub async fn complete_remote(pool: &PgPool, tenant: Uuid, id: Uuid, result: Value) -> Result<()> {
    let n = sqlx::query(
        "update sotun.jobs set status = 'done', progress = 100, result = $3, finished_at = now(), last_error = null
         where id = $1 and tenant_id = $2 and status = 'running'",
    )
    .bind(id)
    .bind(tenant)
    .bind(result)
    .execute(pool)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(Error::conflict("job.not_running"));
    }
    Ok(())
}

/// A remote runner failed. A cancelled job ends `cancelled`; otherwise it is re-queued with
/// back-off until `max_attempts` unless `retry` is false (then it fails at once).
pub async fn fail_remote(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
    error: &str,
    retry: bool,
) -> Result<String> {
    let status: Option<String> = sqlx::query_scalar(
        "update sotun.jobs set
           status = case when cancel_requested then 'cancelled'
                         when $4 and attempts < max_attempts then 'queued' else 'failed' end,
           run_at = now() + make_interval(secs => 5 * power(2, least(attempts, 12))),
           last_error = $3,
           finished_at = case when cancel_requested or not $4 or attempts >= max_attempts then now() end
         where id = $1 and tenant_id = $2 and status = 'running' returning status",
    )
    .bind(id)
    .bind(tenant)
    .bind(error)
    .bind(retry)
    .fetch_optional(pool)
    .await?;
    status.ok_or_else(|| Error::conflict("job.not_running"))
}

/// A remote runner's heartbeat: progress, note, lock refresh. Returns whether a cancel was
/// requested; fails when the job is not running for this tenant (finished, lost or someone else's).
pub async fn heartbeat_remote(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
    progress: i32,
    note: Option<&str>,
) -> Result<bool> {
    let flag: Option<bool> = sqlx::query_scalar(
        "update sotun.jobs set progress = $3, progress_note = coalesce($4, progress_note), locked_at = now()
         where id = $1 and tenant_id = $2 and status = 'running' returning cancel_requested",
    )
    .bind(id)
    .bind(tenant)
    .bind(progress.clamp(0, 100))
    .bind(note)
    .fetch_optional(pool)
    .await?;
    flag.ok_or_else(|| Error::conflict("job.not_running"))
}
