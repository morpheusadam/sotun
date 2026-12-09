//! Where a workspace's chat notifications go (D-NOTIFY-TARGET). Only the chat id is stored; the bot
//! token stays in the server's environment.

use serde_json::{Value, json};
use sotun_kernel::{CapabilityDescriptor, Ctx, Registrar, Tier, handler};
use sotun_types::{Error, Result};
use sqlx::PgPool;

/// A numeric chat, group or channel id, or a public `@channel` name. Empty clears the setting.
fn chat_id(input: &Value) -> Result<&str> {
    let s = input["chat_id"].as_str().unwrap_or_default().trim();
    let digits = s.strip_prefix('-').unwrap_or(s);
    let numeric = (5..=20).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit());
    let public = s.strip_prefix('@').is_some_and(|n| {
        (5..=32).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    });
    if s.is_empty() || numeric || public {
        Ok(s)
    } else {
        Err(Error::bad_request("notify.invalid_chat_id"))
    }
}

pub(crate) fn register(r: &mut Registrar) {
    let empty = json!({ "type": "object", "properties": {}, "additionalProperties": false });
    r.capability(
        CapabilityDescriptor::command(
            "sotun.notify.set_telegram",
            "Set this workspace's Telegram chat",
            Tier::Admin,
            json!({ "type": "object", "properties": { "chat_id": { "type": "string", "maxLength": 64 } }, "required": ["chat_id"], "additionalProperties": false }),
        )
        .describe("The chat that receives this workspace's `telegram` notifications. The server's bot must be a member of it. An empty string clears it."),
        handler(|ctx: Ctx, input: Value| async move {
            let chat = chat_id(&input)?;
            let pool = ctx.resource::<PgPool>()?;
            let mut tx = sotun_db::begin(&pool, &ctx.principal).await?;
            if chat.is_empty() {
                sqlx::query("delete from sotun.notify_targets where tenant_id = sotun.tid() and channel = 'telegram'")
                    .execute(tx.conn())
                    .await?;
            } else {
                sqlx::query("insert into sotun.notify_targets (tenant_id, channel, target) values (sotun.tid(), 'telegram', $1) on conflict (tenant_id, channel) do update set target = excluded.target, updated_at = now()")
                    .bind(chat)
                    .execute(tx.conn())
                    .await?;
            }
            tx.commit().await?;
            Ok(json!({ "ok": true, "chat_id": chat }))
        }),
    );
    r.capability(
        CapabilityDescriptor::command("sotun.notify.get_telegram", "This workspace's Telegram chat", Tier::Admin, empty)
            .describe("The chat id set for this workspace, or an empty string."),
        handler(|ctx: Ctx, _input: Value| async move {
            let pool = ctx.resource::<PgPool>()?;
            let mut tx = sotun_db::begin(&pool, &ctx.principal).await?;
            let chat: Option<String> = sqlx::query_scalar(
                "select target from sotun.notify_targets where tenant_id = sotun.tid() and channel = 'telegram'",
            )
            .fetch_optional(tx.conn())
            .await?;
            tx.commit().await?;
            Ok(json!({ "chat_id": chat.unwrap_or_default() }))
        }),
    );
}
