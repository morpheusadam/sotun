//! The second capability table: capabilities of modules loaded at runtime (D-KRN-01), and the
//! panic boundary around their handlers.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, RwLock};

use futures_util::FutureExt;
use serde_json::Value;

use crate::{CapabilityDescriptor, Ctx, Error, FieldError, HandlerFn, Result};

pub(crate) type Entry = Arc<(CapabilityDescriptor, HandlerFn)>;

#[derive(Default)]
pub(crate) struct DynamicTable {
    caps: RwLock<BTreeMap<String, Entry>>,
}

impl DynamicTable {
    pub(crate) fn get(&self, id: &str) -> Option<Entry> {
        self.read().get(id).cloned()
    }

    pub(crate) fn descriptors(&self) -> Vec<CapabilityDescriptor> {
        self.read().values().map(|e| e.0.clone()).collect()
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, BTreeMap<String, Entry>> {
        // Nothing panics while the lock is held, so poisoning carries no broken state.
        self.caps.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Replace everything `owner` provides with `caps`, all or nothing.
    pub(crate) fn set(
        &self,
        owner: &str,
        reserved: &[&str],
        caps: Vec<(CapabilityDescriptor, HandlerFn)>,
    ) -> Result<()> {
        let mut errors = vec![];
        let mut err = |id: &str, code: &str, msg: String| {
            errors.push(FieldError::new(format!("/capabilities/{id}"), code, msg));
        };
        if owner == "sotun" || reserved.contains(&owner) {
            err(
                owner,
                "kernel.reserved_owner",
                format!("`{owner}` belongs to a built-in plugin and cannot be a module"),
            );
        }
        let mut seen = BTreeSet::new();
        for (d, _) in &caps {
            if !d.id.starts_with(&format!("{owner}.")) {
                err(
                    &d.id,
                    "kernel.owner_prefix",
                    format!("must start with `{owner}.`"),
                );
            }
            if !seen.insert(d.id.as_str()) {
                err(
                    &d.id,
                    "kernel.duplicate_capability",
                    "declared twice".into(),
                );
            }
        }
        if !errors.is_empty() {
            return Err(Error::validation(errors));
        }
        let mut table = self.caps.write().unwrap_or_else(|e| e.into_inner());
        table.retain(|_, e| e.0.owner != owner);
        for (mut d, h) in caps {
            d.owner = owner.to_string();
            table.insert(d.id.clone(), Arc::new((d, h)));
        }
        Ok(())
    }

    /// Calls already running finish against their own `Arc`.
    pub(crate) fn remove(&self, owner: &str) {
        let mut table = self.caps.write().unwrap_or_else(|e| e.into_inner());
        table.retain(|_, e| e.0.owner != owner);
    }
}

/// Run a module handler: a panic becomes the error `kernel.module_panic`, the process lives on.
pub async fn guard(h: &HandlerFn, ctx: Ctx, input: Value) -> Result<Value> {
    match AssertUnwindSafe(async { h(ctx, input).await })
        .catch_unwind()
        .await
    {
        Ok(out) => out,
        Err(p) => {
            let msg = p
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            tracing::error!(panic = %msg, "module handler panicked");
            Err(Error::new(500, "kernel.module_panic").detail("the module handler crashed"))
        }
    }
}
