//! The durable job worker against the real `sotun.jobs` table: a timed-out handler is aborted
//! (COR-1), a job that keeps killing its worker ends `failed` (COR-2), and finished jobs are
//! purged after the retention period (PER-9). Each test uses its own job kind.
mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::json;
use sotun_jobs::{Worker, job_handler};
use sqlx::PgPool;
use uuid::Uuid;

use common::uniq;

/// One job of `kind` (max 5 attempts); `locked_ago` / `finished_ago` in seconds, `None` = null.
async fn insert(
    pool: &PgPool,
    kind: &str,
    status: &str,
    attempts: i32,
    locked_ago: Option<f64>,
    finished_ago: Option<f64>,
) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "insert into sotun.jobs (id, kind, payload, status, attempts, max_attempts, locked_at, finished_at)
         values ($1, $2, $3, $4, $5, 5, now() - make_interval(secs => $6), now() - make_interval(secs => $7))",
    )
    .bind(id)
    .bind(kind)
    .bind(json!({}))
    .bind(status)
    .bind(attempts)
    .bind(locked_ago)
    .bind(finished_ago)
    .execute(pool)
    .await
    .expect("insert job");
    id
}

async fn row(pool: &PgPool, id: Uuid) -> Option<(String, Option<String>, bool)> {
    sqlx::query_as(
        "select status, last_error, finished_at is not null from sotun.jobs where id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .expect("select job")
}

#[tokio::test]
async fn a_stale_job_that_used_all_its_attempts_fails_instead_of_looping() {
    let Some(h) = harness!() else { return };
    let kind = format!("test.poison_{}", uniq());
    let poison = insert(&h.pool, &kind, "running", 5, Some(3600.0), None).await;
    let retry = insert(&h.pool, &kind, "running", 2, Some(3600.0), None).await;

    Worker::new(h.pool.clone())
        .recover_stale()
        .await
        .expect("recover");

    let (status, err, finished) = row(&h.pool, poison).await.unwrap();
    assert_eq!(status, "failed");
    assert!(finished, "a failed job gets finished_at");
    assert!(err.unwrap_or_default().contains("worker lost"));
    let (status, _, finished) = row(&h.pool, retry).await.unwrap();
    assert_eq!(status, "queued", "attempts left: the job runs again");
    assert!(!finished);
}

#[tokio::test]
async fn a_timed_out_handler_is_aborted_not_left_running() {
    let Some(h) = harness!() else { return };
    let kind = format!("test.slow_{}", uniq());
    let id = insert(&h.pool, &kind, "queued", 0, None, None).await;
    let finished = Arc::new(AtomicBool::new(false));
    let flag = finished.clone();
    let worker = Worker::new(h.pool.clone())
        .handler_timeout(Duration::from_millis(100))
        .handle(
            &kind,
            job_handler(move |_pool, _job| {
                let flag = flag.clone();
                async move {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    flag.store(true, Ordering::SeqCst);
                    Ok(())
                }
            }),
        );
    assert!(worker.run_once().await.expect("run"), "the job was claimed");
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(
        !finished.load(Ordering::SeqCst),
        "the aborted attempt must not keep running next to its retry"
    );
    let (status, err, _) = row(&h.pool, id).await.unwrap();
    assert_eq!(status, "queued", "retried with back-off");
    assert!(err.unwrap_or_default().contains("timed out"));
}

#[tokio::test]
async fn finished_jobs_are_purged_after_the_retention_period() {
    let Some(h) = harness!() else { return };
    let kind = format!("test.purge_{}", uniq());
    let day = 86_400.0;
    let old_age = f64::from(sotun_jobs::RETENTION_DAYS + 1) * day;
    let old = insert(&h.pool, &kind, "done", 1, None, Some(old_age)).await;
    let recent = insert(&h.pool, &kind, "failed", 5, None, Some(day)).await;
    let queued = insert(&h.pool, &kind, "queued", 0, None, None).await;

    let (jobs, _) = Worker::new(h.pool.clone()).purge().await.expect("purge");
    assert!(jobs >= 1);
    assert!(
        row(&h.pool, old).await.is_none(),
        "old finished job removed"
    );
    assert!(row(&h.pool, recent).await.is_some(), "recent one kept");
    assert!(row(&h.pool, queued).await.is_some(), "unfinished one kept");
}
