//! D-JOBS-API / D-JOBS-RUNNER: job status, progress, cancel and the remote-runner protocol.
mod common;

use std::time::Duration;

use axum::http::StatusCode;
use serde_json::json;
use sotun_jobs::{Worker, api, job_handler};

use common::uniq;

#[tokio::test]
async fn a_remote_runner_claims_reports_and_finishes_a_job() {
    let Some(env) = harness!() else { return };
    let owner = env.actor("own").await;
    let plain = env.member(&owner, "plain", &["member"]).await;
    let runner = env.member(&owner, "run", &["sotun.runner"]).await;
    let stranger = env.actor("str").await;
    let kind = format!("test.remote_{}", uniq());

    let id = sotun_jobs::enqueue(
        &env.pool,
        Some(owner.tenant_id),
        &kind,
        json!({ "x": 1 }),
        None,
    )
    .await
    .unwrap();
    let id_s = id.to_string();

    // Everyone in the workspace sees it; nobody else does.
    let (s, v) = env
        .call(&plain, "sotun.job.get", json!({ "id": id_s }))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "queued");
    let (s, _) = env
        .call(&stranger, "sotun.job.get", json!({ "id": id_s }))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, v) = env
        .call(&plain, "sotun.job.list", json!({ "kind_prefix": kind }))
        .await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);

    // Only a runner claims.
    let claim = json!({ "kinds": [kind], "runner": "pc-1" });
    let (s, _) = env.call(&plain, "sotun.job.claim", claim.clone()).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, v) = env.call(&runner, "sotun.job.claim", claim.clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["job"]["id"], json!(id_s));
    assert_eq!(v["job"]["payload"]["x"], 1);
    let (_, v) = env.call(&runner, "sotun.job.claim", claim).await;
    assert!(v["job"].is_null(), "nothing left to claim");

    let (s, v) = env
        .call(
            &runner,
            "sotun.job.heartbeat",
            json!({ "id": id_s, "progress": 40, "note": "half" }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["cancel_requested"], false);
    let (_, v) = env
        .call(&owner, "sotun.job.get", json!({ "id": id_s }))
        .await;
    assert_eq!(
        (v["status"].as_str(), v["progress"].as_i64()),
        (Some("running"), Some(40))
    );
    assert_eq!(v["progress_note"], "half");
    assert_eq!(v["runner"], "pc-1");

    let (s, v) = env
        .call(
            &runner,
            "sotun.job.complete",
            json!({ "id": id_s, "result": { "text": "ok" } }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, v) = env
        .call(&owner, "sotun.job.get", json!({ "id": id_s }))
        .await;
    assert_eq!(v["status"], "done");
    assert_eq!(v["progress"], 100);
    assert_eq!(v["result"]["text"], "ok");
    let (s, _) = env
        .call(&runner, "sotun.job.complete", json!({ "id": id_s }))
        .await;
    assert_eq!(
        s,
        StatusCode::CONFLICT,
        "a finished job cannot finish again"
    );
}

#[tokio::test]
async fn cancel_ends_a_queued_job_and_tells_a_running_runner_to_stop() {
    let Some(env) = harness!() else { return };
    let owner = env.actor("own").await;
    let runner = env.member(&owner, "run", &["sotun.runner"]).await;
    let kind = format!("test.cancel_{}", uniq());
    let queued = sotun_jobs::enqueue(&env.pool, Some(owner.tenant_id), &kind, json!({}), None)
        .await
        .unwrap()
        .to_string();
    let (_, v) = env
        .call(&owner, "sotun.job.cancel", json!({ "id": queued }))
        .await;
    assert_eq!(v["status"], "cancelled");
    let (_, v) = env
        .call(
            &runner,
            "sotun.job.claim",
            json!({ "kinds": [kind], "runner": "pc" }),
        )
        .await;
    assert!(v["job"].is_null(), "a cancelled job is not claimed");

    let running = sotun_jobs::enqueue(&env.pool, Some(owner.tenant_id), &kind, json!({}), None)
        .await
        .unwrap()
        .to_string();
    let (_, v) = env
        .call(
            &runner,
            "sotun.job.claim",
            json!({ "kinds": [kind], "runner": "pc" }),
        )
        .await;
    assert_eq!(v["job"]["id"], json!(running));
    let (_, v) = env
        .call(&owner, "sotun.job.cancel", json!({ "id": running }))
        .await;
    assert_eq!(v["status"], "running", "the runner is asked to stop");
    let (_, v) = env
        .call(
            &runner,
            "sotun.job.heartbeat",
            json!({ "id": running, "progress": 10 }),
        )
        .await;
    assert_eq!(v["cancel_requested"], true);
    let (_, v) = env
        .call(
            &runner,
            "sotun.job.fail",
            json!({ "id": running, "error": "stopped" }),
        )
        .await;
    assert_eq!(v["status"], "cancelled");
}

#[tokio::test]
async fn a_failing_runner_job_retries_until_its_attempts_run_out() {
    let Some(env) = harness!() else { return };
    let owner = env.actor("own").await;
    let runner = env.member(&owner, "run", &["sotun.runner"]).await;
    let kind = format!("test.retry_{}", uniq());
    let id = sotun_jobs::enqueue(&env.pool, Some(owner.tenant_id), &kind, json!({}), None)
        .await
        .unwrap()
        .to_string();
    let claim = json!({ "kinds": [kind], "runner": "pc" });
    env.call(&runner, "sotun.job.claim", claim).await;
    let (_, v) = env
        .call(
            &runner,
            "sotun.job.fail",
            json!({ "id": id, "error": "boom" }),
        )
        .await;
    assert_eq!(v["status"], "queued", "re-queued with back-off");
    let (_, v) = env.call(&owner, "sotun.job.get", json!({ "id": id })).await;
    assert_eq!(v["last_error"], "boom");
}

#[tokio::test]
async fn a_server_handler_reports_progress_a_result_and_stops_when_cancelled() {
    let Some(h) = harness!() else { return };
    let kind = format!("test.srv_{}", uniq());
    let id = sotun_jobs::enqueue(&h.pool, None, &kind, json!({}), None)
        .await
        .unwrap();
    let worker = Worker::new(h.pool.clone())
        .watch_every(Duration::from_millis(50))
        .handle_with_timeout(
            &kind,
            job_handler(|pool, job| async move {
                api::set_progress(&pool, job.id, 30, Some("working")).await?;
                api::set_result(&pool, job.id, json!({ "partial": true })).await?;
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(())
            }),
            Duration::from_secs(60),
        );
    let pool = h.pool.clone();
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        sqlx::query("update sotun.jobs set cancel_requested = true where id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
    });
    assert!(worker.run_once().await.unwrap());
    canceller.await.unwrap();
    let (status, note, progress, flag): (String, Option<String>, i32, bool) = sqlx::query_as(
        "select status, progress_note, progress, cancel_requested from sotun.jobs where id = $1",
    )
    .bind(id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(status, "cancelled");
    assert_eq!(
        (note.as_deref(), progress, flag),
        (Some("working"), 30, true)
    );
}
