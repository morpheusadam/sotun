//! Jobs as capabilities (D-JOBS-API, D-JOBS-RUNNER): apps list, read and cancel their durable
//! jobs, and a remote runner (the owner's PC with a CLI, a GPU or local keys) claims, reports on
//! and finishes the kinds no server handler runs. Runners sign in with an API token of a member
//! holding the `sotun.runner` role.

use serde_json::{Value, json};
use sotun_jobs::api;
use sotun_kernel::{CapabilityDescriptor, Ctx, Registrar, Tier, handler};
use sotun_types::{Error, Result};
use sqlx::PgPool;
use uuid::Uuid;

fn object(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

fn job_id(input: &Value) -> Result<Uuid> {
    input["id"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| Error::bad_request("job.invalid_id"))
}

pub(crate) fn register(r: &mut Registrar) {
    let id = json!({ "type": "string", "format": "uuid" });
    r.capability(
        CapabilityDescriptor::query(
            "sotun.job.list",
            "List background jobs",
            object(
                json!({
                    "status": { "type": "string", "enum": ["queued", "running", "done", "failed", "cancelled"] },
                    "kind_prefix": { "type": "string", "maxLength": 100 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 },
                }),
                &[],
            ),
        )
        .describe("Newest jobs of this workspace with status, progress, note and error (no payload)."),
        handler(|ctx: Ctx, input: Value| async move {
            let pool = ctx.resource::<PgPool>()?;
            let tenant = ctx.principal.require_tenant()?;
            let items = api::list(
                &pool,
                tenant,
                input["status"].as_str(),
                input["kind_prefix"].as_str(),
                input["limit"].as_i64().unwrap_or(50),
            )
            .await?;
            Ok(json!({ "items": items }))
        }),
    );
    r.capability(
        CapabilityDescriptor::query(
            "sotun.job.get",
            "Read one background job",
            object(json!({ "id": id }), &["id"]),
        )
        .describe("One job with payload, result, progress and error."),
        handler(|ctx: Ctx, input: Value| async move {
            let pool = ctx.resource::<PgPool>()?;
            api::get(&pool, ctx.principal.require_tenant()?, job_id(&input)?).await
        }),
    );
    r.capability(
        CapabilityDescriptor::command("sotun.job.cancel", "Cancel a background job", Tier::Post, object(json!({ "id": id }), &["id"]))
            .describe("A queued job is cancelled now; a running one is told to stop (its handler or runner stops at the next check). Returns the status."),
        handler(|ctx: Ctx, input: Value| async move {
            let pool = ctx.resource::<PgPool>()?;
            let status = api::cancel(&pool, ctx.principal.require_tenant()?, job_id(&input)?).await?;
            Ok(json!({ "status": status }))
        }),
    );
    r.capability(
        CapabilityDescriptor::command(
            "sotun.job.claim",
            "Runner: claim the next job",
            Tier::Post,
            object(
                json!({
                    "kinds": { "type": "array", "items": { "type": "string", "minLength": 1 }, "minItems": 1, "maxItems": 50 },
                    "runner": { "type": "string", "minLength": 1, "maxLength": 100 },
                }),
                &["kinds", "runner"],
            ),
        )
        .describe("Claim the oldest due job of one of `kinds` (kinds no server handler runs). Returns `{job}` or `{job: null}`."),
        handler(|ctx: Ctx, input: Value| async move {
            let pool = ctx.resource::<PgPool>()?;
            let kinds: Vec<String> = serde_json::from_value(input["kinds"].clone())
                .map_err(|_| Error::bad_request("job.invalid_kinds"))?;
            let runner = input["runner"].as_str().unwrap_or_default();
            let job = api::claim_remote(&pool, ctx.principal.require_tenant()?, &kinds, runner).await?;
            Ok(json!({ "job": job }))
        }),
    );
    r.capability(
        CapabilityDescriptor::command(
            "sotun.job.heartbeat",
            "Runner: report progress",
            Tier::Post,
            object(
                json!({
                    "id": id,
                    "progress": { "type": "integer", "minimum": 0, "maximum": 100 },
                    "note": { "type": "string", "maxLength": 500 },
                }),
                &["id", "progress"],
            ),
        )
        .describe("Progress 0..100 and an optional note; call at least every few minutes or the job is recovered as stale. Returns `{cancel_requested}`: stop and call `sotun.job.fail` when true."),
        handler(|ctx: Ctx, input: Value| async move {
            let pool = ctx.resource::<PgPool>()?;
            let flag = api::heartbeat_remote(
                &pool,
                ctx.principal.require_tenant()?,
                job_id(&input)?,
                input["progress"].as_i64().unwrap_or(0) as i32,
                input["note"].as_str(),
            )
            .await?;
            Ok(json!({ "cancel_requested": flag }))
        }),
    );
    r.capability(
        CapabilityDescriptor::command(
            "sotun.job.complete",
            "Runner: finish a job",
            Tier::Post,
            object(json!({ "id": id, "result": {} }), &["id"]),
        )
        .describe("Mark a running job done and store its result."),
        handler(|ctx: Ctx, input: Value| async move {
            let pool = ctx.resource::<PgPool>()?;
            let result = input.get("result").cloned().unwrap_or(Value::Null);
            api::complete_remote(
                &pool,
                ctx.principal.require_tenant()?,
                job_id(&input)?,
                result,
            )
            .await?;
            Ok(json!({ "ok": true }))
        }),
    );
    r.capability(
        CapabilityDescriptor::command(
            "sotun.job.fail",
            "Runner: report a failure",
            Tier::Post,
            object(
                json!({
                    "id": id,
                    "error": { "type": "string", "maxLength": 2000 },
                    "retry": { "type": "boolean" },
                }),
                &["id", "error"],
            ),
        )
        .describe("Report a failed or stopped job. It is re-queued with back-off until its attempts run out unless `retry` is false; a cancelled job ends `cancelled`. Returns the new status."),
        handler(|ctx: Ctx, input: Value| async move {
            let pool = ctx.resource::<PgPool>()?;
            let status = api::fail_remote(
                &pool,
                ctx.principal.require_tenant()?,
                job_id(&input)?,
                input["error"].as_str().unwrap_or_default(),
                input["retry"].as_bool().unwrap_or(true),
            )
            .await?;
            Ok(json!({ "status": status }))
        }),
    );
}
