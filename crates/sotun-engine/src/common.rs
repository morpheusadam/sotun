//! Small helpers shared by the behaviour modules (workflow, report, io, notification rules).

use serde_json::Value;
use sotun_kernel::{Ctx, Event};
use sotun_model::Filter;
use sotun_types::Principal;
use uuid::Uuid;

/// The caller's user id as text (what `user()` in an expression and `$user` in a filter mean).
pub fn user_of(ctx: &Ctx) -> Option<String> {
    ctx.principal.user_id.map(|u| u.to_string())
}

/// Replace `$user` and `$tenant` in a filter with the caller's values.
pub fn substitute(f: &Filter, p: &Principal) -> Filter {
    let user = p.user_id.map(|u| u.to_string());
    let tenant = p.tenant_id.map(|t| t.to_string());
    f.substitute(&|name| match name {
        "user" => user.clone().map(Value::String),
        "tenant" => tenant.clone().map(Value::String),
        _ => None,
    })
}

/// Emit `<kind>` for the caller's tenant.
pub fn emit_kind(ctx: &Ctx, kind: String, payload: Value) {
    ctx.kernel()
        .emit(ctx, Event::new(kind, ctx.principal.tenant_id, payload));
}

/// An operator principal for background work in one tenant (event handlers, jobs).
pub fn system_principal(tenant_id: Option<Uuid>) -> Principal {
    Principal {
        tenant_id,
        operator: true,
        ..Principal::default()
    }
}
