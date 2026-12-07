//! Extension points: named slots owned by one plugin (`<owner>.<point>`), contributed to by any
//! plugin with typed values. `Add` keeps every contribution; `Exclusive` allows one per key.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sotun_types::FieldError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionMode {
    Add,
    Exclusive,
}

struct Contribution {
    key: String,
    owner: String,
    value: Arc<dyn Any + Send + Sync>,
}

#[derive(Default)]
pub struct ExtensionRegistry {
    points: BTreeMap<String, (ExtensionMode, String)>,
    contributions: BTreeMap<String, Vec<Contribution>>,
}

impl ExtensionRegistry {
    pub(crate) fn declare(&mut self, point: &str, mode: ExtensionMode, owner: &str) {
        self.points
            .insert(point.to_string(), (mode, owner.to_string()));
    }

    pub(crate) fn add(
        &mut self,
        point: &str,
        key: &str,
        owner: &str,
        value: Arc<dyn Any + Send + Sync>,
    ) {
        self.contributions
            .entry(point.to_string())
            .or_default()
            .push(Contribution {
                key: key.to_string(),
                owner: owner.to_string(),
                value,
            });
    }

    pub(crate) fn validate(&self) -> Vec<FieldError> {
        let mut errs = Vec::new();
        for (point, list) in &self.contributions {
            let Some((mode, _)) = self.points.get(point) else {
                errs.push(
                    FieldError::new(
                        format!("/extensions/{point}"),
                        "kernel.unknown_extension_point",
                        format!("no plugin declares `{point}`"),
                    )
                    .hint("declare it with Registrar::extension_point in the owning plugin"),
                );
                continue;
            };
            if *mode == ExtensionMode::Exclusive {
                let mut seen = std::collections::BTreeSet::new();
                for c in list {
                    if !seen.insert(c.key.as_str()) {
                        errs.push(FieldError::new(
                            format!("/extensions/{point}/{}", c.key),
                            "kernel.exclusive_conflict",
                            format!("`{}` contributed twice to exclusive point `{point}` (last by `{}`)", c.key, c.owner),
                        ));
                    }
                }
            }
        }
        errs
    }

    /// Declared points with their mode and owner.
    pub fn points(&self) -> impl Iterator<Item = (&str, ExtensionMode, &str)> {
        self.points
            .iter()
            .map(|(k, (m, o))| (k.as_str(), *m, o.as_str()))
    }

    /// All contributions of type `T` to a point, as `(key, value)`, in registration order.
    pub fn get<T: Send + Sync + 'static>(&self, point: &str) -> Vec<(&str, Arc<T>)> {
        self.contributions
            .get(point)
            .map(|list| {
                list.iter()
                    .filter_map(|c| {
                        c.value
                            .clone()
                            .downcast::<T>()
                            .ok()
                            .map(|v| (c.key.as_str(), v))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}
