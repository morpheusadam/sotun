//! Notification rules (`notifications/<key>.yaml`): on an event, tell people.
//!
//! The rule listens on the event bus. When an event of the rule's model arrives, the engine reads
//! the record as the system, evaluates computed fields, checks the `when` filter and works out the
//! recipients (`created_by`, `updated_by`, a user field of the record, a fixed user id, `members`
//! for every active member, or `others` for every active member but the record's creator). The
//! `inbox` channel writes to the in-app notification list; any other channel is handed to the
//! `notify.deliver` job, which sends it through the registered [`sotun_notify::Notifier`].

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::{Value, json};
use sotun_kernel::{Ctx, Door, Event};
use sotun_model::{ModelDef, NotificationDef};
use sotun_store::{Access, ModelRef, Record, StoreHandle};
use sotun_types::Result;
use sqlx::PgPool;
use uuid::Uuid;

use crate::common::system_principal;
use crate::computed::Plan;

/// What a rule's `on` means for the bus: the prefix to subscribe to, and whether it is exact.
pub fn pattern(on: &str) -> (&str, bool) {
    match on.strip_suffix('*') {
        Some(prefix) => (prefix, false),
        None => (on, true),
    }
}

fn text(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// Fill `{field}` placeholders from the record; unknown names stay as written.
fn render(template: &str, rec: &Record) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('}') {
            Some(end)
                if !after[..end].is_empty()
                    && after[..end]
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_') =>
            {
                let name = &after[..end];
                if rec.contains_key(name) {
                    out.push_str(&text(rec.get(name)));
                } else {
                    out.push('{');
                    out.push_str(name);
                    out.push('}');
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn recipients(nd: &NotificationDef, rec: &Record) -> Vec<Uuid> {
    let mut out: Vec<Uuid> = vec![];
    for t in &nd.to {
        let id = match Uuid::parse_str(t) {
            Ok(id) => Some(id),
            Err(_) => rec
                .get(t.as_str())
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok()),
        };
        if let Some(id) = id
            && !out.contains(&id)
        {
            out.push(id);
        }
    }
    out
}

/// Add the active members of the workspace for the `members` / `others` words of a rule.
/// Fixed e-mail addresses in `to` (only on the `email` channel; a model field of that name wins).
fn fixed_addresses(nd: &NotificationDef, model: &ModelDef) -> Vec<String> {
    if nd.channel != "email" {
        return vec![];
    }
    let mut out: Vec<String> = vec![];
    for t in &nd.to {
        if t.contains('@') && !model.fields.contains_key(t) && !out.contains(t) {
            out.push(t.clone());
        }
    }
    out
}

async fn add_members(
    pool: &PgPool,
    tenant: Uuid,
    nd: &NotificationDef,
    model: &ModelDef,
    rec: &Record,
    to: &mut Vec<Uuid>,
) -> Result<()> {
    let word = |w: &str| nd.to.iter().any(|t| t == w) && !model.fields.contains_key(w);
    let (members, others) = (word("members"), word("others"));
    if !members && !others {
        return Ok(());
    }
    let creator = rec
        .get("created_by")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let mut tx = sotun_db::begin_scoped(pool, None, Some(tenant)).await?;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "select user_id from sotun.memberships where tenant_id = $1 and disabled_at is null",
    )
    .bind(tenant)
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    for id in ids {
        if (members || Some(id) != creator) && !to.contains(&id) {
            to.push(id);
        }
    }
    Ok(())
}

async fn deliver(
    pool: &PgPool,
    tenant: Uuid,
    nd: &NotificationDef,
    user: Uuid,
    title: &str,
    body: &str,
    data: &Value,
) -> Result<()> {
    if nd.channel == "inbox" {
        let mut tx = sotun_db::begin_scoped(pool, None, Some(tenant)).await?;
        sotun_notify::notify(&mut tx, Some(user), title, body, data.clone()).await?;
        tx.commit().await?;
    } else {
        let payload = json!({ "channel": nd.channel, "tenant_id": tenant, "user_id": user, "title": title, "body": body, "data": data });
        sotun_jobs::enqueue(pool, Some(tenant), "notify.deliver", payload, None).await?;
    }
    Ok(())
}

/// The bus handler of one rule.
pub async fn handle(
    ctx: Ctx,
    key: String,
    m: ModelRef,
    nd: Arc<NotificationDef>,
    model: Arc<ModelDef>,
    plan: Arc<Plan>,
    ev: Event,
) {
    if let Err(e) = run(&ctx, &key, &m, &nd, &model, &plan, &ev).await {
        tracing::warn!(rule = %format!("{}.{key}", m.app), event = %ev.kind, error = %e, "notification rule failed");
    }
}

async fn run(
    ctx: &Ctx,
    key: &str,
    m: &ModelRef,
    nd: &NotificationDef,
    model: &ModelDef,
    plan: &Plan,
    ev: &Event,
) -> Result<()> {
    let (prefix, exact) = pattern(&nd.on);
    if exact && ev.kind != prefix {
        return Ok(());
    }
    let (Some(tenant), Some(payload)) = (ev.tenant_id, ev.payload.as_object()) else {
        return Ok(());
    };
    if payload.get("app").and_then(Value::as_str) != Some(m.app.as_str())
        || payload.get("model").and_then(Value::as_str) != Some(nd.model.as_str())
    {
        return Ok(());
    }
    let Some(id) = payload
        .get("id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
    else {
        return Ok(());
    };

    let store = ctx.resource::<StoreHandle>()?;
    let pool = ctx.resource::<PgPool>()?;
    let mut rec = store
        .get(
            &system_principal(Some(tenant)),
            m,
            id,
            &Access::new(Door::Internal),
        )
        .await?;
    plan.apply(model, None, None, None, &mut rec);
    if let Some(w) = &nd.when
        && !w.matches(model, &rec)
    {
        return Ok(());
    }
    let mut to = recipients(nd, &rec);
    add_members(&pool, tenant, nd, model, &rec, &mut to).await?;
    let addresses = fixed_addresses(nd, model);
    if to.is_empty() && addresses.is_empty() {
        return Ok(());
    }
    let title = render(nd.title.get("en"), &rec);
    let body = nd
        .body
        .as_ref()
        .map(|b| render(b.get("en"), &rec))
        .unwrap_or_default();
    let data = json!({ "app": m.app, "model": m.model, "id": id, "event": ev.kind, "rule": key });
    let mut seen: HashSet<Uuid> = HashSet::new();
    for user in to {
        if seen.insert(user)
            && let Err(e) = deliver(&pool, tenant, nd, user, &title, &body, &data).await
        {
            tracing::warn!(rule = key, user = %user, error = %e, "notification not delivered");
        }
    }
    for address in addresses {
        let mut d = data.clone();
        d["address"] = Value::String(address);
        let payload = json!({ "channel": nd.channel, "tenant_id": tenant, "title": title, "body": body, "data": d });
        if let Err(e) =
            sotun_jobs::enqueue(&pool, Some(tenant), "notify.deliver", payload, None).await
        {
            tracing::warn!(rule = key, error = %e, "notification not queued for a fixed address");
        }
    }
    Ok(())
}
