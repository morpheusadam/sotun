//! Workspace members and the caller's signed-in devices as capabilities (D-MEMBER, D-DEVICE), so
//! apps manage them through the kernel instead of reading platform tables. There is deliberately
//! no `invite` capability: the clear invite token would land in idempotency records and agent
//! transcripts; `POST /api/v1/t/{slug}/invites` stays the way in.

use serde_json::{Value, json};
use sotun_kernel::{CapabilityDescriptor, Ctx, Registrar, Tier, handler};
use sotun_tenancy::service;
use sotun_types::{Error, Result};
use sqlx::PgPool;
use uuid::Uuid;

fn object(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

fn user_id(input: &Value) -> Result<Uuid> {
    input["user_id"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| Error::bad_request("tenant.invalid_user_id"))
}

/// Devices belong to a person, not to a workspace, so only that person's own login session may
/// see or end them: never an API token, never an admin on someone else's behalf.
fn own_user(ctx: &Ctx) -> Result<Uuid> {
    ctx.principal
        .user_id
        .filter(|_| ctx.principal.is_session())
        .ok_or_else(|| Error::forbidden("auth.session_required"))
}

pub(crate) fn register(r: &mut Registrar) {
    let uid = json!({ "type": "string", "format": "uuid" });
    r.capability(
        CapabilityDescriptor::query("sotun.member.list", "List workspace members", object(json!({}), &[]))
            .describe("Everyone in this workspace: user id, email, display name, roles and whether their access is on."),
        handler(|ctx: Ctx, _input: Value| async move {
            let pool = ctx.resource::<PgPool>()?;
            Ok(json!({ "items": service::members(&pool, &ctx.principal).await? }))
        }),
    );
    r.capability(
        CapabilityDescriptor::command(
            "sotun.member.set_roles",
            "Change a member's roles",
            Tier::Admin,
            object(json!({ "user_id": uid, "roles": { "type": "array", "items": { "type": "string" }, "minItems": 1 } }), &["user_id", "roles"]),
        )
        .describe("Replace the roles of one member (`owner`, `admin`, `member` or `<app>.<role>`). Only an owner may give or take `owner`."),
        handler(|ctx: Ctx, input: Value| async move {
            let pool = ctx.resource::<PgPool>()?;
            let roles: Vec<String> = serde_json::from_value(input["roles"].clone())
                .map_err(|_| Error::bad_request("tenant.invalid_role"))?;
            service::set_roles(&pool, &ctx.principal, user_id(&input)?, roles).await?;
            Ok(json!({ "ok": true }))
        }),
    );
    r.capability(
        CapabilityDescriptor::command(
            "sotun.member.set_active",
            "Switch a member's access on or off",
            Tier::Admin,
            object(
                json!({ "user_id": uid, "active": { "type": "boolean" } }),
                &["user_id", "active"],
            ),
        )
        .describe(
            "An inactive member keeps their roles and history but cannot enter the workspace.",
        ),
        handler(|ctx: Ctx, input: Value| async move {
            let pool = ctx.resource::<PgPool>()?;
            let active = input["active"]
                .as_bool()
                .ok_or_else(|| Error::bad_request("tenant.active_required"))?;
            service::set_active(&pool, &ctx.principal, user_id(&input)?, active).await?;
            Ok(json!({ "ok": true }))
        }),
    );
    r.capability(
        CapabilityDescriptor::command(
            "sotun.member.remove",
            "Remove a member",
            Tier::Admin,
            object(json!({ "user_id": uid }), &["user_id"]),
        )
        .describe("Take someone out of this workspace. The last owner cannot be removed."),
        handler(|ctx: Ctx, input: Value| async move {
            let pool = ctx.resource::<PgPool>()?;
            service::remove_member(&pool, &ctx.principal, user_id(&input)?).await?;
            Ok(json!({ "ok": true }))
        }),
    );
    r.capability(
        CapabilityDescriptor::query("sotun.device.list", "List your signed-in devices", object(json!({}), &[]))
            .describe("The caller's own login sessions: id, user agent, ip, times and `current`. Needs a signed-in session."),
        handler(|ctx: Ctx, _input: Value| async move {
            let user = own_user(&ctx)?;
            let pool = ctx.resource::<PgPool>()?;
            let mut items = sotun_auth::service::list_sessions(&pool, user).await?;
            for item in &mut items {
                item["current"] = json!(item["id"].as_str() == ctx.session.as_deref());
            }
            Ok(json!({ "items": items }))
        }),
    );
    r.capability(
        CapabilityDescriptor::command(
            "sotun.device.revoke",
            "Sign one of your devices out",
            Tier::Post,
            object(
                json!({ "id": { "type": "string", "minLength": 1 } }),
                &["id"],
            ),
        )
        .describe("End one of the caller's own login sessions (an id from `sotun.device.list`)."),
        handler(|ctx: Ctx, input: Value| async move {
            let user = own_user(&ctx)?;
            let pool = ctx.resource::<PgPool>()?;
            let id = input["id"].as_str().unwrap_or_default();
            sotun_auth::service::revoke_session(&pool, user, id).await?;
            Ok(json!({ "ok": true }))
        }),
    );
}
