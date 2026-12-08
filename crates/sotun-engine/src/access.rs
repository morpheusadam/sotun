//! Policy rules to record access: the `when` row scopes and `fields` masks of the permits that
//! matched, turned into the [`Access`] the store enforces.
//!
//! Besides the caller's own mask, two kinds of field are hidden when the caller could not read
//! their content directly (SEC-10, SEC-9a):
//! - `one2many` / `many2many` fields, unless the target model's `list` is permitted for the caller
//!   without a row scope (the field would otherwise show rows the caller may not list);
//! - fields a child model copies from its parent (`parent.inherit`), unless the caller may `get`
//!   the parent without a row scope and read the source field there (the child row does not say
//!   whether its parent is inside the caller's scope).
//!
//! Targets are resolved through the [`AppCatalog`] resource. When a target cannot be resolved the
//! field is hidden. Admins and operators are never restricted.

use serde_json::{Value, json};
use sotun_authz::{PolicySet, Rule};
use sotun_kernel::Ctx;
use sotun_mcp::AppCatalog;
use sotun_model::{FieldType, Filter, ModelDef, RefTarget};
use sotun_store::Access;
use sotun_types::{Error, Result};

/// Read and write allow-lists of one rule (`None` = every field).
struct Mask {
    read: Option<Vec<String>>,
    write: Option<Vec<String>>,
}

/// Deny every field: what a `fields` value of an unrecognised shape means.
fn closed(why: &str) -> Mask {
    tracing::warn!("a policy `fields` value is malformed ({why}); denying every field");
    Mask {
        read: Some(vec![]),
        write: Some(vec![]),
    }
}

/// A list of strings; `None` when `v` is anything else (including a list with a non-string).
fn strict_names(v: &Value) -> Option<Vec<String>> {
    v.as_array()?
        .iter()
        .map(|x| x.as_str().map(String::from))
        .collect()
}

fn parse_mask(v: Option<&Value>, all: &[String]) -> Mask {
    match v {
        None | Some(Value::Null) => Mask {
            read: None,
            write: None,
        },
        Some(a @ Value::Array(_)) => match strict_names(a) {
            Some(l) => Mask {
                read: Some(l.clone()),
                write: Some(l),
            },
            None => closed("a list entry is not a string"),
        },
        Some(Value::Object(o)) => {
            if o.is_empty()
                || o.keys()
                    .any(|k| !matches!(k.as_str(), "allow" | "deny" | "read" | "write"))
            {
                return closed("expected only allow, deny, read or write");
            }
            let list = |k: &str| -> Option<Option<Vec<String>>> {
                match o.get(k) {
                    None => Some(None),
                    Some(v) => strict_names(v).map(Some),
                }
            };
            let (Some(allow), Some(deny), Some(read), Some(write)) =
                (list("allow"), list("deny"), list("read"), list("write"))
            else {
                return closed("allow, deny, read and write must be lists of strings");
            };
            let mut base = allow;
            if let Some(deny) = deny {
                let from = base.take().unwrap_or_else(|| all.to_vec());
                base = Some(from.into_iter().filter(|f| !deny.contains(f)).collect());
            }
            Mask {
                read: read.or_else(|| base.clone()),
                write: write.or(base),
            }
        }
        Some(_) => closed("expected a list or an object"),
    }
}

/// Union of allow-lists; one unrestricted rule makes the union unrestricted.
fn union(parts: Vec<Option<Vec<String>>>) -> Option<Vec<String>> {
    let mut out: Vec<String> = vec![];
    for p in parts {
        let l = p?;
        for f in l {
            if !out.contains(&f) {
                out.push(f);
            }
        }
    }
    Some(out)
}

fn parse_when(w: &Value) -> Result<Filter> {
    if let Some(o) = w.as_object()
        && o.len() == 1
        && let Some(b) = o.get("owner").and_then(Value::as_bool)
    {
        let f = Filter::eq("created_by", json!("$user"));
        return Ok(if b { f } else { Filter::Not(Box::new(f)) });
    }
    Filter::from_value(w).map_err(|e| {
        Error::internal().detail(format!("a policy `when` is not a valid filter: {e}"))
    })
}

fn rule_scope(rule: &Rule, ctx: &Ctx) -> Result<Option<Filter>> {
    let Some(w) = &rule.when else { return Ok(None) };
    let user = ctx.principal.user_id.map(|u| u.to_string());
    let tenant = ctx.principal.tenant_id.map(|t| t.to_string());
    let f = parse_when(w)?;
    Ok(Some(f.substitute(&|name| match name {
        "user" => user.clone().map(Value::String),
        "tenant" => tenant.clone().map(Value::String),
        _ => None,
    })))
}

/// The user fields that have a column (everything a mask can name).
fn stored_fields(model: &ModelDef) -> Vec<String> {
    model
        .fields
        .iter()
        .filter(|(_, f)| !f.is_virtual_computed())
        .map(|(k, _)| k.clone())
        .collect()
}

/// What `ctx.principal` may touch through capability `cap` on `model`, from the policy alone.
/// The flag is true when a policy restricted the caller (false for operators, tenant admins and
/// kernels without a policy: nothing to hide for them).
fn policy_access(ctx: &Ctx, cap: &str, model: &ModelDef) -> Result<(Access, bool)> {
    let mut a = Access::new(ctx.door);
    a.request_id = Some(ctx.request_id.clone());
    a.stamp = ctx.stamp.clone();
    let p = &ctx.principal;
    let Ok(policy) = ctx.resource::<PolicySet>() else {
        return Ok((a, false));
    };
    if p.operator || (p.tenant_id.is_some() && p.is_tenant_admin()) {
        return Ok((a, false));
    }
    let permits: Vec<&Rule> = policy.matching_permits(p, cap, ctx.door).collect();
    if permits.is_empty() {
        return Err(Error::forbidden("authz.denied").detail(format!("no policy permits `{cap}`")));
    }
    let all = stored_fields(model);

    let mut scopes: Vec<Filter> = vec![];
    let mut unrestricted = false;
    let mut skipped = false;
    for r in &permits {
        match rule_scope(r, ctx)? {
            None => unrestricted = true,
            Some(f) => {
                // `owner` and `$user` need a signed-in caller; a rule that cannot apply adds nothing.
                if p.user_id.is_none() && format!("{}", f.to_value()).contains("$user") {
                    skipped = true;
                } else {
                    scopes.push(f);
                }
            }
        }
    }
    if !unrestricted {
        if scopes.is_empty() && skipped {
            return Err(Error::unauthorized());
        }
        a.scope = Some(if scopes.len() == 1 {
            scopes.remove(0)
        } else {
            Filter::Or(scopes)
        });
    }
    let masks: Vec<Mask> = permits
        .iter()
        .map(|r| parse_mask(r.fields.as_ref(), &all))
        .collect();
    a.read = union(masks.iter().map(|m| m.read.clone()).collect());
    a.write = union(masks.iter().map(|m| m.write.clone()).collect());
    Ok((a, true))
}

/// A model of the catalog with the app and key it was found under.
struct Target<'a> {
    app: String,
    key: String,
    def: &'a ModelDef,
}

/// Resolve a relation's `to:` (relative to `app`) in the catalog; `None` when the catalog is
/// missing, the target is the platform user table, or the model does not exist.
fn resolve<'a>(cat: Option<&'a AppCatalog>, app: &str, to: Option<&str>) -> Option<Target<'a>> {
    let (app, key) = match RefTarget::parse(to?, app)? {
        RefTarget::Local(m) => (app.to_string(), m),
        RefTarget::Other { app, model } => (app, model),
        RefTarget::User => return None,
    };
    let def = cat?.0.iter().find(|a| a.app == app)?.model(&key)?;
    Some(Target { app, key, def })
}

/// The caller's access to `target` through `verb`, or `None` when the capability is not allowed.
fn target_access(ctx: &Ctx, t: &Target, verb: &str) -> Option<Access> {
    let cap = format!("{}.{}.{verb}", t.app, t.key);
    let policy = ctx.resource::<PolicySet>().ok()?;
    policy.decide(&ctx.principal, &cap, ctx.door).ok()?;
    policy_access(ctx, &cap, t.def).ok().map(|(a, _)| a)
}

/// Remove the relation and inherited fields the caller could not read at their source from
/// `a.read`. `app` is the app of the model being read.
fn hide_related(ctx: &Ctx, app: &str, model: &ModelDef, a: &mut Access) {
    let relations: Vec<&str> = model
        .fields
        .iter()
        .filter(|(_, f)| matches!(f.ty, FieldType::One2many | FieldType::Many2many))
        .map(|(k, _)| k.as_str())
        .collect();
    let inherited: Vec<(&str, &str)> = model
        .parent
        .as_ref()
        .map(|p| {
            p.inherit
                .iter()
                .map(|(c, f)| (c.as_str(), f.as_str()))
                .collect()
        })
        .unwrap_or_default();
    if relations.is_empty() && inherited.is_empty() {
        return;
    }
    let catalog = ctx.resource::<AppCatalog>().ok();
    let cat = catalog.as_deref();
    let mut hide: Vec<&str> = vec![];

    for name in relations {
        let to = model.fields.get(name).and_then(|f| f.to.as_deref());
        let listable = resolve(cat, app, to)
            .and_then(|t| target_access(ctx, &t, "list"))
            .is_some_and(|ta| ta.scope.is_none());
        if !listable {
            hide.push(name);
        }
    }

    if !inherited.is_empty() {
        let parent_to = model
            .parent
            .as_ref()
            .and_then(|p| model.fields.get(&p.field))
            .and_then(|f| f.to.as_deref());
        let parent = resolve(cat, app, parent_to).and_then(|t| target_access(ctx, &t, "get"));
        for (child, source) in inherited {
            let readable = parent.as_ref().is_some_and(|pa| {
                pa.scope.is_none()
                    && pa
                        .read
                        .as_ref()
                        .is_none_or(|l| l.iter().any(|x| x == source))
            });
            if !readable {
                hide.push(child);
            }
        }
    }

    if hide.is_empty() {
        return;
    }
    // Unrestricted means every field, virtual computed ones included.
    let current = a
        .read
        .take()
        .unwrap_or_else(|| model.fields.keys().cloned().collect());
    a.read = Some(
        current
            .into_iter()
            .filter(|f| !hide.contains(&f.as_str()))
            .collect(),
    );
}

/// What `ctx.principal` may touch through capability `cap` (`<app>.<model>.<verb>`) on `model`.
pub fn access_for(ctx: &Ctx, cap: &str, model: &ModelDef) -> Result<Access> {
    let (mut a, restricted) = policy_access(ctx, cap, model)?;
    if restricted {
        let app = cap.split('.').next().unwrap_or_default();
        hide_related(ctx, app, model, &mut a);
    }
    Ok(a)
}
