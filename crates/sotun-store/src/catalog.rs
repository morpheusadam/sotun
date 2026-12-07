//! The loaded app definitions, indexed for the store. Built once at start; read-only afterwards.

use std::collections::HashMap;

use sotun_model::{AppDef, FieldDef, FieldType, ModelDef, RefTarget, dependency_order};
use sotun_types::{Error, Result};

/// Address of one model: app key + model key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ModelRef {
    pub app: String,
    pub model: String,
}

impl ModelRef {
    pub fn new(app: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            app: app.into(),
            model: model.into(),
        }
    }
    /// `app.model`.
    pub fn label(&self) -> String {
        format!("{}.{}", self.app, self.model)
    }
}

/// Where a relation field points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Model(ModelRef),
    /// `sotun.user`: a plain uuid, no foreign key.
    User,
}

#[derive(Debug)]
pub struct Catalog {
    apps: Vec<AppDef>,
    order: Vec<usize>,
    by_key: HashMap<String, usize>,
}

impl Catalog {
    pub fn new(apps: Vec<AppDef>) -> Self {
        let order = dependency_order(&apps);
        let by_key = apps
            .iter()
            .enumerate()
            .map(|(i, a)| (a.app.clone(), i))
            .collect();
        Self {
            apps,
            order,
            by_key,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.apps.is_empty()
    }

    /// Apps in the order the planner handles them (dependencies first).
    pub fn ordered(&self) -> Vec<&AppDef> {
        self.order.iter().map(|&i| &self.apps[i]).collect()
    }

    pub fn app(&self, key: &str) -> Option<&AppDef> {
        self.by_key.get(key).map(|&i| &self.apps[i])
    }

    /// Resolve `<app>.<model>` or fail with a 404 `model.not_found`.
    pub fn model(&self, m: &ModelRef) -> Result<(&AppDef, &ModelDef)> {
        let app = self.app(&m.app).ok_or_else(|| {
            Error::not_found("model.not_found").detail(format!("no app `{}` is loaded", m.app))
        })?;
        let model = app.model(&m.model).ok_or_else(|| {
            Error::not_found("model.not_found")
                .detail(format!("app `{}` has no model `{}`", m.app, m.model))
        })?;
        Ok((app, model))
    }

    /// The relation target of a `ref`, `one2many` or `many2many` field declared in `app`.
    pub fn target(&self, app: &AppDef, f: &FieldDef) -> Option<Target> {
        if !f.ty.is_relation() {
            return None;
        }
        match RefTarget::parse(f.to.as_deref()?, &app.app)? {
            RefTarget::User => Some(Target::User),
            RefTarget::Local(m) => Some(Target::Model(ModelRef::new(&app.app, m))),
            RefTarget::Other { app, model } => Some(Target::Model(ModelRef::new(app, model))),
        }
    }

    /// Table of a model inside a tenant schema.
    pub fn table(&self, m: &ModelRef) -> String {
        format!("{}_{}", m.app, m.model)
    }
}

/// Type of a column the store can read, filter and sort on: a stored field or a system column.
pub fn column_info<'a>(
    model: &'a ModelDef,
    name: &str,
) -> Option<(FieldType, Option<&'a FieldDef>)> {
    if let Some(t) = sotun_model::system_column_type(name) {
        return Some((t, None));
    }
    let f = model.fields.get(name)?;
    f.is_stored().then_some((f.ty, Some(f)))
}
