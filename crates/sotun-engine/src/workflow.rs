//! Workflow transitions: one command capability `<app>.<model>.<transition>` per transition.
//!
//! A transition checks, in this order: the caller's access, that the record exists and is not
//! archived, that its state is not final and matches `from`, the caller's roles, the `guard`
//! filter, the accepted input fields; then it applies `accept`ed values and `set` entries, moves the
//! state field, checks `require`, recalculates stored computed fields and writes everything with
//! one optimistic-concurrency `update` (so the audit row and `version` behave like any update).
//! Events: `<app>.<model>.<event>.v1` and `<app>.<model>.transitioned.v1`.

use std::sync::Arc;

use serde_json::{Value, json};
use sotun_kernel::Ctx;
use sotun_model::expr::{EvalCtx, Expr};
use sotun_model::{ModelDef, TransitionDef, WorkflowDef};
use sotun_store::{Access, ModelRef, Record, StoreHandle};
use sotun_types::{Error, FieldError, Result};
use time::OffsetDateTime;

use crate::access::access_for;
use crate::common::{emit_kind, substitute, user_of};
use crate::computed::Plan;
use crate::crud::{finish, id_of, object, unknown_keys};
use crate::hooks::{self, Env};

fn empty(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn run(
    ctx: Ctx,
    m: ModelRef,
    model: Arc<ModelDef>,
    plan: Arc<Plan>,
    wf: Arc<WorkflowDef>,
    name: String,
    t: Arc<TransitionDef>,
    input: Value,
) -> Result<Value> {
    let store = ctx.resource::<StoreHandle>()?;
    let cap = format!("{}.{}.{name}", m.app, m.model);
    let a: Access = access_for(&ctx, &cap, &model)?;
    let o = object(&input)?;
    unknown_keys(o, &["id", "version", "fields"])?;
    let id = id_of(o)?;
    let p = &ctx.principal;
    let user = user_of(&ctx);

    // input fields
    let accepted: Record = match o.get("fields") {
        None | Some(Value::Null) => Record::new(),
        Some(Value::Object(f)) => f.clone(),
        Some(_) => {
            return Err(Error::validation(vec![FieldError::new(
                "/fields",
                "validation.type",
                "`fields` must be an object of field values",
            )]));
        }
    };
    let errs: Vec<FieldError> = accepted
        .keys()
        .filter(|k| !t.accept.contains(k))
        .map(|k| {
            let hint = if t.accept.is_empty() {
                "this transition takes no fields".to_string()
            } else {
                format!("fields it accepts: {}", t.accept.join(", "))
            };
            FieldError::new(
                format!("/fields/{k}"),
                "workflow.field_not_accepted",
                format!("`{k}` cannot be set by `{name}`"),
            )
            .hint(hint)
        })
        .collect();
    if !errs.is_empty() {
        return Err(Error::validation(errs));
    }
    if let Some(w) = &a.write
        && let Some(k) = accepted.keys().find(|k| !w.contains(k))
    {
        return Err(Error::forbidden("forbidden.field").detail(format!("you may not write `{k}`")));
    }

    // the record, with the caller's row scope but no field masks
    let mut ia = Access::new(a.door);
    ia.scope = a.scope.clone();
    ia.request_id = a.request_id.clone();
    let mut rec = store.get(p, &m, id, &ia).await?;
    if !empty(rec.get("archived_at")) {
        return Err(
            Error::conflict("workflow.archived").detail("the record is archived; restore it first")
        );
    }
    let version = match o.get("version") {
        None | Some(Value::Null) => rec.get("version").and_then(Value::as_i64).unwrap_or(1),
        Some(v) => v.as_i64().filter(|n| *n >= 1).ok_or_else(|| {
            Error::validation(vec![FieldError::new(
                "/version",
                "validation.type",
                "`version` must be a positive integer",
            )])
        })?,
    };
    plan.apply(&model, user.as_deref(), None, None, &mut rec);

    // state
    let from = rec
        .get(&wf.field)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if wf.final_states.contains(&from) {
        return Err(Error::conflict("workflow.final_state")
            .detail(format!("the record is `{from}`, a final state")));
    }
    if !t.from.contains(&from) {
        return Err(
            Error::conflict("workflow.invalid_transition").detail(format!(
                "`{name}` moves records from {} but this one is `{from}`",
                t.from.states().join(" or ")
            )),
        );
    }

    // roles
    if !(p.operator || (p.tenant_id.is_some() && p.is_tenant_admin()))
        && !t.roles.is_empty()
        && !t.roles.iter().any(|r| p.has_role(r))
    {
        return Err(Error::forbidden("workflow.role_required").detail(format!(
            "`{name}` needs one of the roles: {}",
            t.roles.join(", ")
        )));
    }

    // guard
    if let Some(g) = &t.guard
        && !substitute(g, p).matches(&model, &rec)
    {
        let msg = t
            .guard_message
            .as_ref()
            .map(|m| m.get("en").to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("the condition for `{name}` is not met"));
        return Err(Error::conflict("workflow.guard_failed").detail(msg));
    }

    // apply: accepted fields, then `set`, then the state
    let now = OffsetDateTime::now_utc();
    let mut scratch = rec.clone();
    let mut patch = Record::new();
    let mut engine = a.engine_fields.clone();
    for (k, v) in &accepted {
        scratch.insert(k.clone(), v.clone());
        patch.insert(k.clone(), v.clone());
        engine.push(k.clone());
    }
    for (k, v) in &t.set {
        let Some(def) = model.fields.get(k) else {
            continue;
        };
        let value = match v {
            Value::String(s) if s.starts_with('=') => match Expr::parse(&s[1..]) {
                Ok(e) => {
                    plan.apply(&model, user.as_deref(), None, None, &mut scratch);
                    e.eval_for(
                        &EvalCtx {
                            rec: &scratch,
                            model: &model,
                            user: user.as_deref(),
                            now,
                        },
                        def,
                    )
                    .unwrap_or(Value::Null)
                }
                Err(e) => {
                    return Err(Error::internal().detail(format!(
                        "transition `{name}`: bad expression in set `{k}`: {}",
                        e.msg
                    )));
                }
            },
            other => other.clone(),
        };
        scratch.insert(k.clone(), value.clone());
        patch.insert(k.clone(), value);
        engine.push(k.clone());
    }
    scratch.insert(wf.field.clone(), Value::String(t.to.clone()));
    patch.insert(wf.field.clone(), Value::String(t.to.clone()));
    engine.push(wf.field.clone());

    // require
    let errs: Vec<FieldError> = t
        .require
        .iter()
        .filter(|f| empty(scratch.get(*f)))
        .map(|f| {
            FieldError::new(
                format!("/fields/{f}"),
                "workflow.required",
                format!("`{f}` must be set before `{name}`"),
            )
            .hint("send it in `fields`, or set it on the record first")
        })
        .collect();
    if !errs.is_empty() {
        return Err(Error::validation(errs));
    }

    // plugin hooks: may set their declared fields or refuse the transition
    let env = Env {
        ctx: &ctx,
        store: &store,
        m: &m,
        model: &model,
        a: &a,
    };
    if hooks::wants_before(&ctx, &m, &name) {
        hooks::before(&env, &name, Some(id), &mut scratch, &mut patch, &mut engine).await?;
    }

    // stored computed fields
    plan.apply(&model, user.as_deref(), None, None, &mut scratch);
    plan.eval_stored(&model, &scratch, &mut patch, user.as_deref(), &mut engine)?;

    let mut ua = a.clone();
    ua.engine_fields = engine;
    let out = store.update(p, &m, id, version, &patch, &ua).await?;

    let payload = json!({ "app": m.app, "model": m.model, "id": out.get("id"), "version": out.get("version"), "transition": name, "from": from, "to": t.to });
    let kind = format!("{}.{}.{}.v1", m.app, m.model, t.event_name());
    let generic = format!("{}.{}.transitioned.v1", m.app, m.model);
    if kind != generic {
        emit_kind(&ctx, kind, payload.clone());
    }
    emit_kind(&ctx, generic, payload);
    hooks::after(&env, &name, Some(id), &out).await;
    Ok(Value::Object(finish(&ctx, &model, &plan, &a, out)))
}
