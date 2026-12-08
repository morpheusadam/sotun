//! Policy rules to record access: the `when` row scopes and `fields` masks of the permits that
//! matched, turned into the [`Access`] the store enforces.

use serde_json::{Value, json};
use sotun_authz::{PolicySet, Rule};
use sotun_kernel::Ctx;
use sotun_model::{Filter, ModelDef};
use sotun_store::Access;
use sotun_types::{Error, Result};

/// Read and write allow-lists of one rule (`None` = every field).
struct Mask {
    read: Option<Vec<String>>,
    write: Option<Vec<String>>,
}

fn names(v: Option<&Value>) -> Option<Vec<String>> {
    v.and_then(Value::as_array).map(|a| {
        a.iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect()
    })
}

fn parse_mask(v: Option<&Value>, all: &[String]) -> Mask {
    match v {
        None | Some(Value::Null) => Mask {
            read: None,
            write: None,
        },
        Some(Value::Array(_)) => {
            let l = names(v);
            Mask {
                read: l.clone(),
                write: l,
            }
        }
        Some(Value::Object(o)) => {
            let mut base: Option<Vec<String>> = names(o.get("allow"));
            if let Some(deny) = names(o.get("deny")) {
                let from = base.take().unwrap_or_else(|| all.to_vec());
                base = Some(from.into_iter().filter(|f| !deny.contains(f)).collect());
            }
            Mask {
                read: names(o.get("read")).or_else(|| base.clone()),
                write: names(o.get("write")).or(base),
            }
        }
        Some(_) => Mask {
            read: None,
            write: None,
        },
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

/// What `ctx.principal` may touch through capability `cap` on `model`.
pub fn access_for(ctx: &Ctx, cap: &str, model: &ModelDef) -> Result<Access> {
    let mut a = Access::new(ctx.door);
    a.request_id = Some(ctx.request_id.clone());
    a.stamp = ctx.stamp.clone();
    let p = &ctx.principal;
    let Ok(policy) = ctx.resource::<PolicySet>() else {
        return Ok(a);
    };
    if p.operator || (p.tenant_id.is_some() && p.is_tenant_admin()) {
        return Ok(a);
    }
    let permits: Vec<&Rule> = policy.matching_permits(p, cap, ctx.door).collect();
    if permits.is_empty() {
        return Err(Error::forbidden("authz.denied").detail(format!("no policy permits `{cap}`")));
    }
    let all: Vec<String> = model
        .fields
        .iter()
        .filter(|(_, f)| !f.is_virtual_computed())
        .map(|(k, _)| k.clone())
        .collect();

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
    Ok(a)
}
