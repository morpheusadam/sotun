//! Computed fields (`compute: "<expression>"`).
//!
//! * **Virtual** (default): no column. The engine evaluates the expression after every read, in
//!   dependency order. A virtual field is left out of a record when any field it reads is absent,
//!   for instance because the caller's field mask hides it. Requests for a subset of fields are
//!   widened with the fields the expression needs and trimmed again afterwards.
//! * **Stored** (`stored: true`): a real column the engine fills before every create and update, so
//!   the value can be filtered, sorted, indexed and reported on. Callers cannot write it.

use std::collections::HashSet;

use serde_json::Value;
use sotun_model::expr::{EvalCtx, Expr};
use sotun_model::{ModelDef, system_column_type};
use sotun_store::{Access, ModelRef, Record, StoreHandle};
use sotun_types::{Error, FieldError, Principal, Result};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct Item {
    pub name: String,
    pub expr: Expr,
}

/// The computed fields of one model, each list in evaluation order.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub virtuals: Vec<Item>,
    pub stored: Vec<Item>,
}

/// A field request after widening (see [`Plan::widen`]).
#[derive(Debug, Clone, Default)]
pub struct Widened {
    /// What to ask the store for (`None` = its default: every readable field).
    pub fields: Option<Vec<String>>,
    /// Virtual fields to evaluate (`None` = all of them).
    pub needed: Option<HashSet<String>>,
    /// Fields added only so a virtual field can be computed; removed from the output again.
    pub helpers: Vec<String>,
}

fn order(items: Vec<Item>) -> Vec<Item> {
    let names: HashSet<String> = items.iter().map(|i| i.name.clone()).collect();
    let mut done: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    let mut rest = items;
    while !rest.is_empty() {
        let (ready, wait): (Vec<Item>, Vec<Item>) = rest.into_iter().partition(|i| {
            i.expr
                .refs()
                .iter()
                .all(|r| *r == i.name || !names.contains(r) || done.contains(r))
        });
        if ready.is_empty() {
            // a cycle (the validator rejects them); keep the remaining items rather than loop
            out.extend(wait);
            break;
        }
        done.extend(ready.iter().map(|i| i.name.clone()));
        out.extend(ready);
        rest = wait;
    }
    out
}

fn readable(a: &Access, field: &str) -> bool {
    a.read.as_ref().is_none_or(|r| r.iter().any(|x| x == field))
}

impl Plan {
    pub fn new(model: &ModelDef) -> Plan {
        let (mut v, mut s) = (vec![], vec![]);
        for (name, f) in &model.fields {
            let Some(src) = &f.compute else { continue };
            match Expr::parse(src) {
                Ok(expr) => {
                    let item = Item {
                        name: name.clone(),
                        expr,
                    };
                    if f.stored { s.push(item) } else { v.push(item) }
                }
                Err(e) => {
                    tracing::warn!(field = %name, error = %e, "computed field skipped: bad expression")
                }
            }
        }
        Plan {
            virtuals: order(v),
            stored: order(s),
        }
    }

    /// Callers may not write a stored computed field.
    pub fn reject_stored(&self, fields: &Record) -> Result<()> {
        let errs: Vec<FieldError> = self
            .stored
            .iter()
            .filter(|i| fields.contains_key(&i.name))
            .map(|i| {
                FieldError::new(
                    format!("/fields/{}", i.name),
                    "validation.readonly",
                    format!(
                        "`{}` is computed by the engine and cannot be written",
                        i.name
                    ),
                )
                .hint("remove it from the input")
            })
            .collect();
        if errs.is_empty() {
            Ok(())
        } else {
            Err(Error::validation(errs))
        }
    }

    fn is_virtual(&self, name: &str) -> bool {
        self.virtuals.iter().any(|i| i.name == name)
    }

    /// Prepare a `fields` list for the store: virtual names are removed and the fields they read
    /// are added (when the caller may read them). `fields: None` needs no widening.
    pub fn widen(&self, a: &Access, fields: Option<Vec<String>>) -> Widened {
        let Some(fields) = fields else {
            return Widened::default();
        };
        if self.virtuals.is_empty() {
            return Widened {
                fields: Some(fields),
                needed: Some(HashSet::new()),
                helpers: vec![],
            };
        }
        // closure of the wanted virtual fields over virtual dependencies
        let mut needed: HashSet<String> = fields
            .iter()
            .filter(|f| self.is_virtual(f))
            .cloned()
            .collect();
        loop {
            let before = needed.len();
            for item in &self.virtuals {
                if needed.contains(&item.name) {
                    for r in item.expr.refs() {
                        if self.is_virtual(r) {
                            needed.insert(r.clone());
                        }
                    }
                }
            }
            if needed.len() == before {
                break;
            }
        }
        let mut store_fields: Vec<String> = fields
            .iter()
            .filter(|f| !self.is_virtual(f))
            .cloned()
            .collect();
        let mut helpers: Vec<String> = needed
            .iter()
            .filter(|n| !fields.contains(n))
            .cloned()
            .collect();
        for item in self.virtuals.iter().filter(|i| needed.contains(&i.name)) {
            for r in item.expr.refs() {
                if self.is_virtual(r)
                    || system_column_type(r).is_some()
                    || store_fields.contains(r)
                    || !readable(a, r)
                {
                    continue;
                }
                store_fields.push(r.clone());
                helpers.push(r.clone());
            }
        }
        Widened {
            fields: Some(store_fields),
            needed: Some(needed),
            helpers,
        }
    }

    /// Evaluate the virtual fields into `rec` (`needed: None` = all of them; `read` = the caller's
    /// read mask). A field whose inputs are missing from the record is left out.
    pub fn apply(
        &self,
        model: &ModelDef,
        user: Option<&str>,
        read: Option<&[String]>,
        needed: Option<&HashSet<String>>,
        rec: &mut Record,
    ) {
        if self.virtuals.is_empty() {
            return;
        }
        let now = OffsetDateTime::now_utc();
        for item in &self.virtuals {
            if needed.is_some_and(|n| !n.contains(&item.name))
                || read.is_some_and(|r| !r.contains(&item.name))
            {
                continue;
            }
            let Some(def) = model.fields.get(&item.name) else {
                continue;
            };
            let cx = EvalCtx {
                rec,
                model,
                user,
                now,
            };
            if let Ok(v) = item.expr.eval_for(&cx, def) {
                rec.insert(item.name.clone(), v);
            }
        }
    }

    /// The scratch record of a create: the input plus defaults (or null) for every plain stored field.
    pub fn create_scratch(&self, model: &ModelDef, input: &Record) -> Record {
        let mut scratch = Record::new();
        for (k, f) in &model.fields {
            if f.compute.is_some() || !f.is_stored() {
                continue;
            }
            let v = input
                .get(k)
                .cloned()
                .or_else(|| f.default.clone())
                .unwrap_or(Value::Null);
            scratch.insert(k.clone(), v);
        }
        scratch
    }

    /// Calculate the stored computed fields from `base` (the record as it will be after the write)
    /// and add them to `patch`; their names go into `engine` so the store lets them through.
    ///
    /// A null result is the documented outcome of division by zero or overflow and is stored as
    /// null. An input that is missing from the record is different: it would silently store a
    /// wrong (null) value, so the write fails instead.
    pub fn eval_stored(
        &self,
        model: &ModelDef,
        base: &Record,
        patch: &mut Record,
        user: Option<&str>,
        engine: &mut Vec<String>,
    ) -> Result<()> {
        if self.stored.is_empty() {
            return Ok(());
        }
        let now = OffsetDateTime::now_utc();
        let mut scratch = base.clone();
        for item in &self.stored {
            let Some(def) = model.fields.get(&item.name) else {
                continue;
            };
            let cx = EvalCtx {
                rec: &scratch,
                model,
                user,
                now,
            };
            let v = item.expr.eval_for(&cx, def).map_err(|m| {
                Error::internal().detail(format!(
                    "stored field `{}` could not be calculated: input `{}` is missing",
                    item.name, m.0
                ))
            })?;
            scratch.insert(item.name.clone(), v.clone());
            patch.insert(item.name.clone(), v);
            if !engine.contains(&item.name) {
                engine.push(item.name.clone());
            }
        }
        Ok(())
    }
}

/// Remove helper fields again.
pub fn strip(rec: &mut Record, helpers: &[String]) {
    for h in helpers {
        rec.remove(h);
    }
}

/// Read one record with the caller's row scope but without field masks (the engine needs every
/// input of a computed field, whatever the caller may see).
pub async fn current(
    store: &StoreHandle,
    p: &Principal,
    m: &ModelRef,
    id: Uuid,
    a: &Access,
) -> Result<Record> {
    let mut ia = Access::new(a.door);
    ia.scope = a.scope.clone();
    ia.request_id = a.request_id.clone();
    store.get(p, m, id, &ia).await
}
