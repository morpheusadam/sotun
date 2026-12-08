//! Semantic validation of definitions. Never stops at the first problem: every rule that fails
//! adds a [`FieldError`] with an exact path (`apps/crm/models/lead.yaml/fields/amount/type`), a
//! stable code and a hint an agent can apply directly.

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use sotun_types::{Error, FieldError, Result, is_valid_key};

use crate::filter::Filter;
use crate::types::{
    AppDef, FieldDef, FieldType, I18n, ModelDef, RESERVED, RESERVED_APP_KEYS, RefTarget, STANDARD_VERBS, ViewDef,
    ViewKind, system_column_type,
};
use crate::util::{decimal_shape, is_date, is_datetime, is_semver, suggest};

/// Longest identifier Postgres keeps.
pub const MAX_IDENT: usize = 63;

#[derive(Default)]
pub struct Sink(pub Vec<FieldError>);

impl Sink {
    pub(crate) fn add(&mut self, path: impl Into<String>, code: &str, msg: impl Into<String>) {
        self.0.push(FieldError::new(path, code, msg));
    }
    pub(crate) fn hint(
        &mut self,
        path: impl Into<String>,
        code: &str,
        msg: impl Into<String>,
        hint: impl Into<String>,
    ) {
        self.0.push(FieldError::new(path, code, msg).hint(hint));
    }
    fn push_unique(&mut self, e: FieldError) {
        if !self.0.contains(&e) {
            self.0.push(e);
        }
    }
    fn finish(self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Error::validation(self.0))
        }
    }
}

pub(crate) fn did_you_mean<'a>(
    word: &str,
    candidates: impl IntoIterator<Item = &'a str>,
    fallback: &str,
) -> String {
    match suggest(word, candidates) {
        Some(s) => format!("did you mean `{s}`?"),
        None => fallback.to_string(),
    }
}

pub(crate) fn i18n_empty(t: &I18n) -> bool {
    match t {
        I18n::Plain(s) => s.trim().is_empty(),
        I18n::Map(m) => m.values().all(|s| s.trim().is_empty()),
    }
}

/// Validate one app on its own. `base` is the app folder as shown in error paths.
///
/// References to models of other apps are only checked for syntax here; [`validate_apps`] checks
/// that the other app exists, is listed in `depends_on` and has the model.
pub fn validate_app(app: &AppDef, base: &str) -> Result<()> {
    let mut s = Sink::default();
    check_app(app, base, &mut s);
    s.finish()
}

pub fn check_app(app: &AppDef, base: &str, s: &mut Sink) {
    let head = format!("{base}/app.yaml");
    if !is_valid_key(&app.app) {
        s.hint(
            format!("{head}/app"),
            "definition.bad_key",
            format!("`{}` is not a valid app key", app.app),
            "lower-case snake_case, starts with a letter, at most 63 characters",
        );
    } else if RESERVED_APP_KEYS.contains(&app.app.as_str()) {
        s.hint(
            format!("{head}/app"),
            "definition.reserved_app",
            format!(
                "`{}` is reserved by the platform (its own name, a capability namespace or a REST route)",
                app.app
            ),
            format!("pick another app key; reserved: {}", RESERVED_APP_KEYS.join(", ")),
        );
    }
    if !is_semver(&app.version) {
        s.hint(
            format!("{head}/version"),
            "definition.bad_version",
            format!("`{}` is not a version", app.version),
            "use MAJOR.MINOR.PATCH, e.g. 0.1.0",
        );
    }
    if i18n_empty(&app.title) {
        s.add(
            format!("{head}/title"),
            "definition.empty_title",
            "title is empty",
        );
    }
    let mut seen = HashSet::new();
    for (i, d) in app.depends_on.iter().enumerate() {
        let p = format!("{head}/depends_on/{i}");
        if !is_valid_key(d) {
            s.add(
                p,
                "definition.bad_key",
                format!("`{d}` is not a valid app key"),
            );
        } else if *d == app.app {
            s.add(
                p,
                "definition.self_dependency",
                "an app cannot depend on itself",
            );
        } else if !seen.insert(d.as_str()) {
            s.add(
                p,
                "definition.duplicate_dependency",
                format!("`{d}` is listed twice"),
            );
        }
    }

    for (mk, m) in &app.models {
        check_model(app, base, mk, m, s);
    }
    for (vk, v) in &app.views {
        check_view(app, base, vk, v, s);
    }
    crate::validate_behaviour::check_workflows(app, base, s);
    crate::validate_behaviour::check_reports(app, base, s);
    crate::validate_behaviour::check_notifications(app, base, s);
    crate::validate_behaviour::check_jobs(app, base, s);
    crate::validate_plugins::check_plugins(app, base, s);
    check_policies(app, base, s);
}

// ---------------------------------------------------------------------------------- models

fn is_scalar_stored(f: &FieldDef) -> bool {
    f.is_stored() && !matches!(f.ty, FieldType::Json | FieldType::File)
}

/// Can a column named `name` be used for sorting, indexing or uniqueness?
fn scalar_column(m: &ModelDef, name: &str) -> std::result::Result<(), String> {
    if RESERVED.contains(&name) {
        return Ok(());
    }
    match m.fields.get(name) {
        None => Err(format!("no field `{name}`")),
        Some(f) if f.is_virtual_computed() => {
            Err(format!("`{name}` is computed on read and has no column"))
        }
        Some(f) if matches!(f.ty, FieldType::One2many | FieldType::Many2many) => {
            Err(format!("`{name}` is a to-many relation and has no column"))
        }
        Some(f) if matches!(f.ty, FieldType::Json | FieldType::File) => Err(format!(
            "`{name}` is {} and cannot be ordered or indexed",
            f.ty.as_str()
        )),
        Some(_) => Ok(()),
    }
}

pub(crate) fn field_names(m: &ModelDef) -> Vec<&str> {
    m.fields
        .keys()
        .map(|k| k.as_str())
        .chain(RESERVED.iter().copied())
        .collect()
}

fn check_model(app: &AppDef, base: &str, mk: &str, m: &ModelDef, s: &mut Sink) {
    let mp = format!("{base}/models/{mk}.yaml");
    if !is_valid_key(mk) {
        s.hint(
            &mp,
            "definition.bad_key",
            format!("model key `{mk}` is invalid"),
            "the file name is the model key: snake_case, e.g. `sales_order.yaml`",
        );
    }
    let table = app.table_name(mk);
    if table.len() > MAX_IDENT {
        s.hint(
            &mp,
            "definition.name_too_long",
            format!(
                "table name `{table}` is {} characters (max {MAX_IDENT})",
                table.len()
            ),
            "shorten the app or model key",
        );
    }
    if i18n_empty(&m.title) {
        s.add(
            format!("{mp}/title"),
            "definition.empty_title",
            "title is empty",
        );
    }
    if m.fields.is_empty() {
        s.hint(
            format!("{mp}/fields"),
            "definition.no_fields",
            "a model needs at least one field",
            "fields: { name: { type: string, required: true } }",
        );
    }

    for (fk, f) in &m.fields {
        check_field(app, mk, m, fk, f, &format!("{mp}/fields/{fk}"), s);
    }

    if let Some(d) = &m.display {
        let p = format!("{mp}/display");
        match m.fields.get(d) {
            None => s.hint(
                p,
                "definition.unknown_field",
                format!("no field `{d}`"),
                did_you_mean(d, field_names(m), "use a field of this model"),
            ),
            Some(f) if !is_scalar_stored(f) || f.ty == FieldType::Ref => s.hint(
                p,
                "definition.bad_display",
                format!("`{d}` cannot be the display field ({})", f.ty.as_str()),
                "pick a stored text, number, date or enum field",
            ),
            Some(_) => {}
        }
    }

    for (i, cols) in m.unique.iter().enumerate() {
        check_column_list(
            m,
            cols,
            &format!("{mp}/unique/{i}"),
            "definition.bad_unique",
            s,
        );
    }
    let mut seen_unique: Vec<Vec<&String>> = vec![];
    for (i, cols) in m.unique.iter().enumerate() {
        let key: Vec<&String> = cols.iter().collect();
        if seen_unique.contains(&key) {
            s.add(
                format!("{mp}/unique/{i}"),
                "definition.duplicate_unique",
                "the same unique constraint is declared twice",
            );
        }
        seen_unique.push(key);
    }

    let mut idx_names = HashSet::new();
    for (i, ix) in m.indexes.iter().enumerate() {
        let p = format!("{mp}/indexes/{i}");
        check_column_list(
            m,
            &ix.fields,
            &format!("{p}/fields"),
            "definition.bad_index",
            s,
        );
        if let Some(n) = &ix.name {
            if !is_valid_key(n) {
                s.hint(
                    format!("{p}/name"),
                    "definition.bad_key",
                    format!("index name `{n}` is invalid"),
                    "snake_case",
                );
            } else if !idx_names.insert(n.as_str()) {
                s.add(
                    format!("{p}/name"),
                    "definition.duplicate_name",
                    format!("index name `{n}` is used twice"),
                );
            }
        }
    }

    let mut check_names = HashSet::new();
    for (i, c) in m.constraints.iter().enumerate() {
        let p = format!("{mp}/constraints/{i}");
        if !is_valid_key(&c.name) {
            s.hint(
                format!("{p}/name"),
                "definition.bad_key",
                format!("constraint name `{}` is invalid", c.name),
                "snake_case, e.g. `amount_positive`",
            );
        } else if !check_names.insert(c.name.as_str()) {
            s.add(
                format!("{p}/name"),
                "definition.duplicate_name",
                format!("constraint name `{}` is used twice", c.name),
            );
        }
        let mut errs = vec![];
        c.check.validate(m, &format!("{p}/check"), &mut errs);
        for e in errs {
            s.0.push(e);
        }
        if uses_variable(&c.check) {
            s.hint(
                format!("{p}/check"),
                "definition.constraint_variable",
                "constraints cannot use `$` variables",
                "a database check sees only the row; use literal values",
            );
        }
    }

    for (i, key) in m.sort.iter().enumerate() {
        let name = key.strip_prefix('-').unwrap_or(key);
        if let Err(msg) = scalar_column(m, name) {
            s.hint(
                format!("{mp}/sort/{i}"),
                "definition.bad_sort",
                msg,
                did_you_mean(
                    name,
                    field_names(m),
                    "sort by a stored field; `-name` = descending",
                ),
            );
        }
    }

    for (i, key) in m.fulltext.iter().enumerate() {
        let p = format!("{mp}/fulltext/{i}");
        match m.fields.get(key) {
            None => s.hint(
                p,
                "definition.bad_fulltext",
                format!("no field `{key}`"),
                did_you_mean(
                    key,
                    field_names(m),
                    "name a text-like field of this model",
                ),
            ),
            Some(f)
                if f.is_virtual_computed()
                    || !matches!(
                        f.ty,
                        FieldType::String
                            | FieldType::Text
                            | FieldType::Email
                            | FieldType::Phone
                            | FieldType::Url
                            | FieldType::Enum
                    ) =>
            {
                s.hint(
                    p,
                    "definition.bad_fulltext",
                    format!(
                        "`{key}` ({}) cannot be searched as text",
                        f.ty.as_str()
                    ),
                    "full-text search covers stored string, text, email, phone, url and enum fields"
                        .to_string(),
                )
            }
            Some(_) => {
                if m.fulltext[..i].contains(key) {
                    s.add(&p, "definition.bad_fulltext", format!("`{key}` is listed twice"));
                }
            }
        }
    }

    if let Some(old) = &m.renamed_from {
        let p = format!("{mp}/renamed_from");
        if !is_valid_key(old) {
            s.add(
                &p,
                "definition.bad_key",
                format!("`{old}` is not a valid model key"),
            );
        } else if old == mk {
            s.add(
                &p,
                "definition.bad_rename",
                "renamed_from equals the current key",
            );
        } else if app.models.contains_key(old) {
            s.hint(
                &p,
                "definition.bad_rename",
                format!("model `{old}` still exists, so it was not renamed"),
                "remove renamed_from, or delete the old model",
            );
        }
    }
    crate::validate_behaviour::check_compute_cycles(m, &mp, s);
    if let Some(pd) = &m.parent {
        check_parent(app, mk, m, pd, &format!("{mp}/parent"), s);
    }
    check_stored_over_links(m, &mp, s);
}

/// Stored computed fields are evaluated by the engine before the store writes, so they cannot
/// depend (directly or through other computed fields) on values the store fills in afterwards:
/// roll-ups and inherited fields would leave them stale.
fn check_stored_over_links(m: &ModelDef, mp: &str, s: &mut Sink) {
    let inherited: HashSet<&str> = m
        .parent
        .iter()
        .flat_map(|pd| pd.inherit.keys().map(|k| k.as_str()))
        .collect();
    for (fk, f) in &m.fields {
        let (Some(_), true) = (&f.compute, f.stored) else {
            continue;
        };
        let mut seen: HashSet<String> = HashSet::new();
        let mut todo: Vec<String> = vec![fk.clone()];
        let mut hit: Option<(String, &str)> = None;
        while let Some(k) = todo.pop() {
            if !seen.insert(k.clone()) {
                continue;
            }
            let Some(src) = m.fields.get(&k).and_then(|o| o.compute.as_deref()) else {
                continue;
            };
            let Ok(e) = crate::expr::Expr::parse(src) else {
                continue;
            };
            for r in e.refs() {
                match m.fields.get(r) {
                    Some(o) if o.rollup.is_some() => {
                        hit = Some((r.clone(), "definition.bad_rollup"))
                    }
                    Some(_) if inherited.contains(r.as_str()) => {
                        hit = Some((r.clone(), "definition.bad_parent"))
                    }
                    Some(o) if o.compute.is_some() => todo.push(r.clone()),
                    _ => {}
                }
                if hit.is_some() {
                    break;
                }
            }
            if hit.is_some() {
                break;
            }
        }
        if let Some((r, code)) = hit {
            s.hint(
                format!("{mp}/fields/{fk}/compute"),
                code,
                format!("stored computed `{fk}` depends on `{r}`, which the store fills in after the computation"),
                "drop `stored: true` so it is computed on read",
            );
        }
    }
}

fn check_parent(
    app: &AppDef,
    mk: &str,
    m: &ModelDef,
    pd: &crate::types::ParentDef,
    pp: &str,
    s: &mut Sink,
) {
    let fp = format!("{pp}/field");
    let Some(rf) = m.fields.get(&pd.field) else {
        s.hint(
            fp,
            "definition.unknown_field",
            format!("no field `{}`", pd.field),
            did_you_mean(
                &pd.field,
                field_names(m),
                "name the `ref` field that points at the parent",
            ),
        );
        return;
    };
    let target = match (
        rf.ty,
        rf.to.as_deref().and_then(|t| RefTarget::parse(t, &app.app)),
    ) {
        (FieldType::Ref, Some(RefTarget::Local(t))) if t != mk => t,
        _ => {
            s.hint(
                fp,
                "definition.bad_parent",
                format!(
                    "`{}` must be a `ref` to another model of the same app",
                    pd.field
                ),
                "parent: { field: entry }, where entry is `type: ref, to: journal_entry`",
            );
            return;
        }
    };
    let Some(pm) = app.models.get(&target) else {
        return; // reported by the relation check
    };
    if !rf.required {
        s.hint(
            format!("{pp}/field"),
            "definition.bad_parent",
            "the parent field must be `required: true`, or a child could exist without a parent",
            "add `required: true` to the field",
        );
    }
    if let Some(w) = &pd.editable_when {
        let mut errs = vec![];
        w.validate(pm, &format!("{pp}/editable_when"), &mut errs);
        for e in errs {
            s.0.push(e);
        }
        if uses_variable(w) {
            s.add(
                format!("{pp}/editable_when"),
                "definition.constraint_variable",
                "`editable_when` cannot use `$` variables",
            );
        }
    } else if pd.locked_message.is_some() {
        s.add(
            format!("{pp}/locked_message"),
            "definition.not_applicable",
            "`locked_message` needs `editable_when`",
        );
    }
    for (ck, pk) in &pd.inherit {
        let ip = format!("{pp}/inherit/{ck}");
        if *ck == pd.field {
            s.add(
                &ip,
                "definition.bad_parent",
                "the parent field cannot inherit",
            );
            continue;
        }
        let (Some(cf), Some(pf)) = (m.fields.get(ck), pm.fields.get(pk)) else {
            s.hint(
                &ip,
                "definition.unknown_field",
                format!("`{ck}` must be a field of this model and `{pk}` a field of `{target}`"),
                "inherit: { child_field: parent_field }",
            );
            continue;
        };
        if !is_scalar_stored(cf)
            || !is_scalar_stored(pf)
            || cf.ty == FieldType::Ref
            || cf.ty != pf.ty
        {
            s.hint(
                &ip,
                "definition.bad_parent",
                format!("`{ck}` and `{pk}` must be stored scalar fields of the same type"),
                "date, enum, string, bool and number fields work",
            );
        } else if cf.ty == FieldType::Enum && cf.values != pf.values {
            s.hint(
                &ip,
                "definition.bad_parent",
                format!("enum `{ck}` and `{pk}` must list the same values"),
                "copy the `values` list",
            );
        } else if matches!(cf.ty, FieldType::Decimal | FieldType::Money)
            && cf.effective_scale() < pf.effective_scale()
        {
            // The copy into the children is plain SQL: a smaller scale would round silently.
            s.hint(
                &ip,
                "definition.bad_parent",
                format!("`{ck}` has fewer decimal places than `{pk}`"),
                "give the child field the same `scale` as the parent field",
            );
        }
        if pf.rollup.is_some() {
            s.hint(
                &ip,
                "definition.bad_parent",
                format!("`{pk}` is a roll-up; roll-ups are not copied into children"),
                "inherit a field the parent writes itself",
            );
        }
        if cf.compute.is_some() || cf.rollup.is_some() {
            s.add(
                &ip,
                "definition.bad_parent",
                format!("`{ck}` is computed and cannot inherit"),
            );
        }
    }
}

fn check_column_list(m: &ModelDef, cols: &[String], path: &str, code: &str, s: &mut Sink) {
    if cols.is_empty() {
        s.add(path, code, "the list of fields is empty");
    }
    let mut seen = HashSet::new();
    for (j, c) in cols.iter().enumerate() {
        let p = format!("{path}/{j}");
        if !seen.insert(c.as_str()) {
            s.add(&p, code, format!("`{c}` is listed twice"));
        }
        if let Err(msg) = scalar_column(m, c) {
            s.hint(
                p,
                code,
                msg,
                did_you_mean(c, field_names(m), "use stored, non-json fields"),
            );
        }
    }
}

fn uses_variable(f: &Filter) -> bool {
    fn val(v: &Value) -> bool {
        match v {
            Value::String(s) => s.starts_with('$'),
            Value::Array(a) => a.iter().any(val),
            _ => false,
        }
    }
    match f {
        Filter::Cmp { value, .. } => val(value),
        Filter::And(v) | Filter::Or(v) => v.iter().any(uses_variable),
        Filter::Not(x) => uses_variable(x),
    }
}

// ---------------------------------------------------------------------------------- fields

fn check_field(
    app: &AppDef,
    mk: &str,
    m: &ModelDef,
    fk: &str,
    f: &FieldDef,
    fp: &str,
    s: &mut Sink,
) {
    let ty = f.ty;
    if !is_valid_key(fk) || RESERVED.contains(&fk) {
        s.hint(
            fp,
            "definition.bad_field_key",
            format!("field key `{fk}` is invalid or reserved"),
            format!("snake_case; reserved: {}", RESERVED.join(", ")),
        );
    }
    if app.table_name(mk).len() + 2 + fk.len() > MAX_IDENT && ty == FieldType::Many2many {
        s.hint(
            fp,
            "definition.name_too_long",
            format!(
                "join table `{}_{mk}__{fk}` is longer than {MAX_IDENT} characters",
                app.app
            ),
            "shorten the field key",
        );
    }

    // --- properties that only make sense for some types
    if ty != FieldType::Enum && !f.values.is_empty() {
        s.hint(
            format!("{fp}/values"),
            "definition.not_applicable",
            format!("`values` only applies to enum, not {}", ty.as_str()),
            "remove `values`",
        );
    }
    if !ty.is_relation() && f.to.is_some() {
        s.hint(
            format!("{fp}/to"),
            "definition.not_applicable",
            format!("`to` only applies to relations, not {}", ty.as_str()),
            "remove `to`",
        );
    }
    if ty != FieldType::One2many && f.inverse.is_some() {
        s.add(
            format!("{fp}/inverse"),
            "definition.not_applicable",
            "`inverse` only applies to one2many",
        );
    }
    if ty != FieldType::Ref && f.on_delete.is_some() {
        s.add(
            format!("{fp}/on_delete"),
            "definition.not_applicable",
            "`on_delete` only applies to ref (many2one)",
        );
    }
    if f.scale.is_some() && !matches!(ty, FieldType::Decimal | FieldType::Money) {
        s.add(
            format!("{fp}/scale"),
            "definition.not_applicable",
            "`scale` only applies to decimal and money",
        );
    }
    let limits_ok = (ty.is_textual() && ty != FieldType::Enum) || ty.is_numeric();
    if !limits_ok {
        if f.max.is_some() {
            s.add(
                format!("{fp}/max"),
                "definition.not_applicable",
                format!("`max` does not apply to {}", ty.as_str()),
            );
        }
        if f.min.is_some() {
            s.add(
                format!("{fp}/min"),
                "definition.not_applicable",
                format!("`min` does not apply to {}", ty.as_str()),
            );
        }
    }

    // --- per-type rules
    if let Some(sc) = f.scale
        && sc > 18
    {
        s.hint(
            format!("{fp}/scale"),
            "definition.bad_scale",
            format!("scale {sc} is too large"),
            "scale is 0 to 18",
        );
    }
    if ty.is_textual() && ty != FieldType::Enum {
        if let Some(mx) = f.max
            && mx < 1
        {
            s.add(
                format!("{fp}/max"),
                "definition.bad_limit",
                "max length must be at least 1",
            );
        }
        if let Some(mn) = f.min
            && mn < 0
        {
            s.add(
                format!("{fp}/min"),
                "definition.bad_limit",
                "min length cannot be negative",
            );
        }
    }
    if let (Some(mn), Some(mx)) = (f.min, f.max)
        && limits_ok
        && mn > mx
    {
        s.add(
            format!("{fp}/min"),
            "definition.bad_limit",
            format!("min {mn} is greater than max {mx}"),
        );
    }

    if ty == FieldType::Enum {
        if f.values.is_empty() {
            s.hint(
                format!("{fp}/values"),
                "definition.enum_values",
                "enum needs `values`",
                "values: [new, won, lost]",
            );
        }
        let mut seen = HashSet::new();
        for (i, v) in f.values.iter().enumerate() {
            let p = format!("{fp}/values/{i}");
            if v.trim().is_empty() || v.len() > 100 || v.chars().any(|c| c.is_control()) {
                s.add(
                    &p,
                    "definition.bad_enum_value",
                    "enum values must be 1 to 100 characters without control characters",
                );
            } else if !seen.insert(v.as_str()) {
                s.add(
                    &p,
                    "definition.duplicate_enum_value",
                    format!("`{v}` is listed twice"),
                );
            }
        }
    }

    // --- relations
    if ty.is_relation() {
        check_relation(app, mk, fk, f, fp, s);
        if matches!(ty, FieldType::One2many | FieldType::Many2many) {
            if f.required {
                s.add(
                    format!("{fp}/required"),
                    "definition.not_applicable",
                    "to-many relations cannot be required",
                );
            }
            if f.unique || f.index {
                s.add(
                    fp,
                    "definition.not_applicable",
                    "to-many relations have no column to index or make unique",
                );
            }
        }
        if ty == FieldType::Ref {
            if f.on_delete() == crate::types::OnDelete::SetNull && f.required {
                s.hint(
                    format!("{fp}/on_delete"),
                    "definition.conflicting",
                    "on_delete `set_null` cannot work on a required field",
                    "make the field optional or use `restrict`/`cascade`",
                );
            }
            if matches!(
                f.to.as_deref().and_then(|t| RefTarget::parse(t, &app.app)),
                Some(RefTarget::User)
            ) && f.on_delete.is_some()
            {
                s.add(
                    format!("{fp}/on_delete"),
                    "definition.not_applicable",
                    "references to `sotun.user` have no foreign key, so `on_delete` has no effect",
                );
            }
        }
    }

    // --- computed fields
    if let Some(expr) = &f.compute {
        if expr.trim().is_empty() {
            s.add(
                format!("{fp}/compute"),
                "definition.bad_compute",
                "compute expression is empty",
            );
        }
        if ty.is_relation() || matches!(ty, FieldType::Json | FieldType::File) {
            s.add(
                format!("{fp}/compute"),
                "definition.bad_compute",
                format!("a computed field cannot be {}", ty.as_str()),
            );
        }
        if f.required || f.default.is_some() || f.unique || (f.index && !f.stored) {
            s.hint(fp, "definition.bad_compute", "a computed field cannot be required, unique or have a default, and only a stored one can be indexed", "remove those keys; the value is derived");
        }
        crate::validate_behaviour::check_compute(m, fk, f, fp, s);
    } else if f.stored {
        crate::validate_behaviour::check_compute(m, fk, f, fp, s);
    }
    if matches!(ty, FieldType::Json | FieldType::File) && (f.unique || f.index) {
        s.hint(
            fp,
            "definition.not_applicable",
            format!("{} fields cannot be unique or indexed", ty.as_str()),
            "remove `unique`/`index`",
        );
    }

    // --- default
    if let Some(d) = &f.default
        && !d.is_null()
    {
        let p = format!("{fp}/default");
        if ty.is_relation() {
            s.add(
                &p,
                "definition.bad_default",
                "relations cannot have a default",
            );
        } else if f.compute.is_none()
            && let Err(msg) = check_default(f, d)
        {
            s.hint(p, "definition.bad_default", msg, default_hint(ty));
        }
    }
    if f.readonly && f.required && f.default.is_none() && f.compute.is_none() {
        s.hint(
            fp,
            "definition.conflicting",
            "a required read-only field without a default can never get a value",
            "add a default, or drop `readonly`",
        );
    }

    // --- ref_where
    if f.ref_where.is_some() || f.ref_message.is_some() {
        let target = f.to.as_deref().and_then(|t| RefTarget::parse(t, &app.app));
        match (ty, target) {
            (FieldType::Ref, Some(RefTarget::Local(t))) => {
                if let (Some(w), Some(tm)) = (&f.ref_where, app.models.get(&t)) {
                    let mut errs = vec![];
                    w.validate(tm, &format!("{fp}/ref_where"), &mut errs);
                    for e in errs {
                        s.0.push(e);
                    }
                    if uses_variable(w) {
                        s.add(
                            format!("{fp}/ref_where"),
                            "definition.constraint_variable",
                            "`ref_where` cannot use `$` variables",
                        );
                    }
                } else if f.ref_where.is_none() {
                    s.add(
                        format!("{fp}/ref_message"),
                        "definition.not_applicable",
                        "`ref_message` needs `ref_where`",
                    );
                }
            }
            _ => s.hint(
                format!("{fp}/ref_where"),
                "definition.not_applicable",
                "`ref_where` only works on a `ref` to a model of the same app",
                "remove it, or point the field at a model of this app",
            ),
        }
    }
    // --- rollup
    if let Some(r) = &f.rollup {
        check_rollup(app, mk, fk, f, r, &format!("{fp}/rollup"), s);
    }
    // --- rename
    if let Some(old) = &f.renamed_from {
        let p = format!("{fp}/renamed_from");
        if !is_valid_key(old) {
            s.add(
                &p,
                "definition.bad_key",
                format!("`{old}` is not a valid field key"),
            );
        } else if old == fk {
            s.add(
                &p,
                "definition.bad_rename",
                "renamed_from equals the current key",
            );
        } else if m.fields.contains_key(old) {
            s.hint(
                &p,
                "definition.bad_rename",
                format!("field `{old}` still exists, so it was not renamed"),
                "remove renamed_from, or delete the old field",
            );
        } else if m
            .fields
            .values()
            .filter(|o| o.renamed_from.as_deref() == Some(old.as_str()))
            .count()
            > 1
        {
            s.add(
                &p,
                "definition.bad_rename",
                format!("two fields claim to be renamed from `{old}`"),
            );
        }
    }
}

fn check_rollup(
    app: &AppDef,
    mk: &str,
    fk: &str,
    f: &FieldDef,
    r: &crate::types::RollupDef,
    rp: &str,
    s: &mut Sink,
) {
    if !f.readonly {
        s.hint(
            rp,
            "definition.bad_rollup",
            format!("roll-up field `{fk}` must be `readonly: true`"),
            "the store writes it; callers must not",
        );
    }
    if f.compute.is_some() || f.required || f.unique {
        s.add(
            rp,
            "definition.bad_rollup",
            "a roll-up field cannot be computed, required or unique",
        );
    }
    if !matches!(f.ty, FieldType::Int | FieldType::Decimal | FieldType::Money) {
        s.add(
            rp,
            "definition.bad_rollup",
            "a roll-up field must be `int`, `decimal` or `money`",
        );
    }
    let Some(cm) = app.models.get(&r.from) else {
        s.hint(
            format!("{rp}/from"),
            "definition.unknown_model",
            format!("no model `{}` in app `{}`", r.from, app.app),
            did_you_mean(
                &r.from,
                app.models.keys().map(|k| k.as_str()),
                "name a model of this app",
            ),
        );
        return;
    };
    let ok_via = cm.fields.get(&r.via).is_some_and(|v| {
        v.ty == FieldType::Ref
            && matches!(
                v.to.as_deref().and_then(|t| RefTarget::parse(t, &app.app)),
                Some(RefTarget::Local(ref t)) if t == mk
            )
    });
    if !ok_via {
        s.hint(
            format!("{rp}/via"),
            "definition.bad_rollup",
            format!(
                "`{}` must be a `ref` field of `{}` that points at `{mk}`",
                r.via, r.from
            ),
            "via: entry",
        );
    }
    match &r.sum {
        None => {
            if f.ty != FieldType::Int {
                s.add(
                    rp,
                    "definition.bad_rollup",
                    "a count roll-up must be an `int` field",
                );
            }
        }
        Some(sf) => match cm.fields.get(sf) {
            Some(c)
                if c.is_stored()
                    && matches!(c.ty, FieldType::Int | FieldType::Decimal | FieldType::Money) =>
            {
                if f.ty == FieldType::Int && c.ty != FieldType::Int {
                    s.add(
                        rp,
                        "definition.bad_rollup",
                        "summing a decimal needs a `decimal` or `money` roll-up field",
                    );
                } else if f.ty != FieldType::Int
                    && c.ty != FieldType::Int
                    && c.effective_scale() > f.effective_scale()
                {
                    s.hint(
                        format!("{rp}/sum"),
                        "definition.bad_rollup",
                        format!("`{sf}` has more decimal places than roll-up field `{fk}`"),
                        "give the roll-up field at least the `scale` of the summed field",
                    );
                }
                if c.rollup.is_some() {
                    s.hint(
                        format!("{rp}/sum"),
                        "definition.bad_rollup",
                        format!("`{sf}` is itself a roll-up; roll-ups do not chain"),
                        "sum a field the child writes itself",
                    );
                }
                if cm
                    .parent
                    .as_ref()
                    .is_some_and(|pd| pd.inherit.contains_key(sf))
                {
                    s.hint(
                        format!("{rp}/sum"),
                        "definition.bad_rollup",
                        format!("`{sf}` is inherited from the parent and cannot be summed"),
                        "sum a field the child writes itself",
                    );
                }
            }
            _ => s.hint(
                format!("{rp}/sum"),
                "definition.bad_rollup",
                format!(
                    "`{sf}` must be a stored `int`, `decimal` or `money` field of `{}`",
                    r.from
                ),
                "sum: debit",
            ),
        },
    }
}

fn default_hint(ty: FieldType) -> &'static str {
    match ty {
        FieldType::Date => "use YYYY-MM-DD or `today`",
        FieldType::Datetime => {
            "use an RFC 3339 timestamp with a zone, e.g. 2026-12-08T10:00:00Z, or `now`"
        }
        FieldType::Money | FieldType::Decimal => "write the number as a string: \"9.99\"",
        FieldType::Enum => "use one of `values`",
        FieldType::Bool => "true or false",
        FieldType::Int => "a whole number",
        _ => "match the field type",
    }
}

pub(crate) fn check_default(f: &FieldDef, d: &Value) -> std::result::Result<(), String> {
    match f.ty {
        FieldType::String
        | FieldType::Text
        | FieldType::Email
        | FieldType::Phone
        | FieldType::Url => {
            let Some(t) = d.as_str() else {
                return Err("default must be text".into());
            };
            if let Some(mx) = f.max
                && t.chars().count() as i64 > mx
            {
                return Err(format!("default is longer than max {mx}"));
            }
            if let Some(mn) = f.min
                && (t.chars().count() as i64) < mn
            {
                return Err(format!("default is shorter than min {mn}"));
            }
            Ok(())
        }
        FieldType::Int => {
            let Some(n) = d.as_i64() else {
                return Err("default must be a whole number".into());
            };
            if f.min.is_some_and(|mn| n < mn) || f.max.is_some_and(|mx| n > mx) {
                return Err("default is outside min/max".into());
            }
            Ok(())
        }
        FieldType::Decimal | FieldType::Money => {
            let text = match d {
                Value::String(t) => t.clone(),
                Value::Number(n) => n.to_string(),
                _ => return Err("default must be a number or a numeric string".into()),
            };
            let Some((_, frac)) = decimal_shape(&text) else {
                return Err(format!("`{text}` is not a plain decimal number"));
            };
            if frac > f.effective_scale() as usize {
                return Err(format!(
                    "`{text}` has more than {} decimal places",
                    f.effective_scale()
                ));
            }
            Ok(())
        }
        FieldType::Bool => d
            .is_boolean()
            .then_some(())
            .ok_or_else(|| "default must be true or false".to_string()),
        FieldType::Date => match d.as_str() {
            Some("today") => Ok(()),
            Some(t) if is_date(t) => Ok(()),
            _ => Err("default must be a date YYYY-MM-DD or `today`".into()),
        },
        FieldType::Datetime => match d.as_str() {
            Some("now") => Ok(()),
            Some(t) if is_datetime(t) => Ok(()),
            _ => Err("default must be an RFC 3339 timestamp with a zone, or `now`".into()),
        },
        FieldType::Enum => match d.as_str() {
            Some(t) if f.values.iter().any(|v| v == t) => Ok(()),
            Some(t) => Err(format!("`{t}` is not one of the enum values")),
            None => Err("default must be one of the enum values".into()),
        },
        FieldType::Json => Ok(()),
        FieldType::File => Err("file fields cannot have a default".into()),
        FieldType::Ref | FieldType::One2many | FieldType::Many2many => {
            Err("relations cannot have a default".into())
        }
    }
}

fn check_relation(app: &AppDef, mk: &str, fk: &str, f: &FieldDef, fp: &str, s: &mut Sink) {
    let tp = format!("{fp}/to");
    let Some(to) = &f.to else {
        s.hint(
            tp,
            "definition.ref_target",
            format!("{} needs `to`", f.ty.as_str()),
            "to: contact  (a model of this app), other_app.model, or sotun.user",
        );
        return;
    };
    let Some(target) = RefTarget::parse(to, &app.app) else {
        s.hint(
            tp,
            "definition.bad_target",
            format!("`{to}` is not a valid target"),
            "use `model`, `app.model` or `sotun.user`",
        );
        return;
    };
    match (&target, f.ty) {
        (RefTarget::Local(t), ty) => {
            let Some(tm) = app.models.get(t) else {
                s.hint(
                    tp,
                    "definition.unknown_model",
                    format!("no model `{t}` in app `{}`", app.app),
                    did_you_mean(
                        t,
                        app.models.keys().map(|k| k.as_str()),
                        "create models/<key>.yaml",
                    ),
                );
                return;
            };
            if ty == FieldType::One2many {
                check_inverse(app, mk, fk, f, tm, t, fp, s);
            }
        }
        (RefTarget::Other { .. } | RefTarget::User, FieldType::One2many) => {
            s.hint(
                tp,
                "definition.bad_target",
                "one2many must point to a model of the same app",
                "model the back-reference on the other side as a ref field instead",
            );
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn check_inverse(
    app: &AppDef,
    mk: &str,
    fk: &str,
    f: &FieldDef,
    tm: &ModelDef,
    t: &str,
    fp: &str,
    s: &mut Sink,
) {
    let ip = format!("{fp}/inverse");
    let Some(inv) = &f.inverse else {
        s.hint(
            ip,
            "definition.inverse_missing",
            "one2many needs `inverse`: the ref field on the target that points back",
            format!("inverse: <field of {t}>  (add `{{type: ref, to: {mk}}}` there)"),
        );
        return;
    };
    match tm.fields.get(inv) {
        None => s.hint(
            ip,
            "definition.unknown_field",
            format!("model `{t}` has no field `{inv}`"),
            format!(
                "add `{inv}: {{ type: ref, to: {mk} }}` to models/{t}.yaml, or {}",
                did_you_mean(inv, tm.fields.keys().map(|k| k.as_str()), "fix the name")
            ),
        ),
        Some(back) => {
            let points_back = back.ty == FieldType::Ref
                && matches!(back.to.as_deref().and_then(|x| RefTarget::parse(x, &app.app)), Some(RefTarget::Local(ref l)) if l == mk);
            if !points_back {
                s.hint(
                    ip,
                    "definition.bad_inverse",
                    format!("`{t}.{inv}` is not a ref field pointing back to `{mk}`"),
                    format!(
                        "`{t}.{inv}` must be `{{ type: ref, to: {mk} }}`; this field is `{mk}.{fk}`"
                    ),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------------- views

fn view_field<'a>(m: &'a ModelDef, name: &str) -> Option<&'a FieldDef> {
    m.fields.get(name)
}

fn check_view(app: &AppDef, base: &str, vk: &str, v: &ViewDef, s: &mut Sink) {
    let vp = format!("{base}/views/{vk}.yaml");
    if !is_valid_key(vk) {
        s.add(
            &vp,
            "definition.bad_key",
            format!("view key `{vk}` is invalid"),
        );
    }
    let Some(m) = app.models.get(&v.model) else {
        s.hint(
            format!("{vp}/model"),
            "definition.unknown_model",
            format!("no model `{}` in app `{}`", v.model, app.app),
            did_you_mean(
                &v.model,
                app.models.keys().map(|k| k.as_str()),
                "use the model key (its file name)",
            ),
        );
        return;
    };
    let known = || field_names(m);
    let known_hint = |name: &str| did_you_mean(name, known(), "use a field of the model");

    let any_field = |name: &str| view_field(m, name).is_some() || RESERVED.contains(&name);
    for (i, c) in v.columns.iter().enumerate() {
        if !any_field(c) {
            s.hint(
                format!("{vp}/columns/{i}"),
                "definition.unknown_field",
                format!("no field `{c}` in model `{}`", v.model),
                known_hint(c),
            );
        }
    }
    for (i, key) in v.sort.iter().enumerate() {
        let name = key.strip_prefix('-').unwrap_or(key);
        if let Err(msg) = scalar_column(m, name) {
            s.hint(
                format!("{vp}/sort/{i}"),
                "definition.bad_sort",
                msg,
                known_hint(name),
            );
        }
    }
    for (i, c) in v.search.iter().enumerate() {
        match view_field(m, c) {
            None => s.hint(
                format!("{vp}/search/{i}"),
                "definition.unknown_field",
                format!("no field `{c}` in model `{}`", v.model),
                known_hint(c),
            ),
            Some(f) if !(f.ty.is_textual() && f.is_stored()) => s.hint(
                format!("{vp}/search/{i}"),
                "definition.bad_search",
                format!("`{c}` is {} and cannot be searched as text", f.ty.as_str()),
                "list text fields only",
            ),
            Some(_) => {}
        }
    }
    for (si, sec) in v.sections.iter().enumerate() {
        for (i, c) in sec.fields.iter().enumerate() {
            if view_field(m, c).is_none() {
                s.hint(
                    format!("{vp}/sections/{si}/fields/{i}"),
                    "definition.unknown_field",
                    format!("no field `{c}` in model `{}`", v.model),
                    known_hint(c),
                );
            }
        }
    }
    if let Some(f) = &v.filter {
        let mut errs = vec![];
        f.validate(m, &format!("{vp}/filter"), &mut errs);
        for e in errs {
            s.0.push(e);
        }
    }
    if let Some(g) = &v.group_by {
        let p = format!("{vp}/group_by");
        match view_field(m, g) {
            None => s.hint(
                p,
                "definition.unknown_field",
                format!("no field `{g}` in model `{}`", v.model),
                known_hint(g),
            ),
            Some(f) if !matches!(f.ty, FieldType::Enum | FieldType::Ref | FieldType::Bool) => s
                .hint(
                    p,
                    "definition.bad_group_by",
                    format!("cannot group by {} field `{g}`", f.ty.as_str()),
                    "group by an enum, ref or bool field",
                ),
            Some(_) => {}
        }
    }
    match v.kind {
        ViewKind::Kanban => match &v.group_by {
            None => s.hint(
                &vp,
                "definition.view_requires",
                "a kanban view needs `group_by`",
                "group_by: stage  (an enum or ref field)",
            ),
            Some(g)
                if view_field(m, g)
                    .is_some_and(|f| !matches!(f.ty, FieldType::Enum | FieldType::Ref)) =>
            {
                s.hint(
                    format!("{vp}/group_by"),
                    "definition.bad_group_by",
                    "kanban columns come from an enum or ref field",
                    "pick an enum or ref field",
                )
            }
            Some(_) => {}
        },
        ViewKind::Calendar => match &v.date {
            None => s.hint(
                &vp,
                "definition.view_requires",
                "a calendar view needs `date`",
                "date: due_on  (a date or datetime field)",
            ),
            Some(d) => {
                let p = format!("{vp}/date");
                match view_field(m, d) {
                    None => s.hint(
                        p,
                        "definition.unknown_field",
                        format!("no field `{d}` in model `{}`", v.model),
                        known_hint(d),
                    ),
                    Some(f) if !matches!(f.ty, FieldType::Date | FieldType::Datetime) => s.hint(
                        p,
                        "definition.bad_date_field",
                        format!("`{d}` is {}", f.ty.as_str()),
                        "use a date or datetime field",
                    ),
                    Some(_) => {}
                }
            }
        },
        ViewKind::List | ViewKind::Form => {}
    }
}

// ---------------------------------------------------------------------------------- policies

/// Models of this app a capability pattern can match. `None` = the pattern is about another app
/// (or is the global `*`) and is not checked here.
fn matched_models<'a>(
    app: &'a AppDef,
    pattern: &str,
    path: &str,
    s: &mut Sink,
) -> Option<Vec<&'a str>> {
    if pattern == "*" {
        return None;
    }
    let parts: Vec<&str> = pattern.split('.').collect();
    if parts[0] != app.app {
        return None;
    }
    let Some(model_part) = parts.get(1) else {
        return Some(app.models.keys().map(|k| k.as_str()).collect());
    };
    if *model_part == "report" {
        if let Some(rk) = parts.get(2)
            && !rk.contains('*')
            && !app.reports.contains_key(*rk)
        {
            s.hint(
                path,
                "policy.unknown_report",
                format!("`{pattern}`: app `{}` has no report `{rk}`", app.app),
                did_you_mean(
                    rk,
                    app.reports.keys().map(|k| k.as_str()),
                    "reports live in reports/<key>.yaml",
                ),
            );
        }
        return Some(vec![]);
    }
    let models: Vec<&str> = if *model_part == "*" {
        app.models.keys().map(|k| k.as_str()).collect()
    } else if let Some(prefix) = model_part.strip_suffix('*') {
        app.models
            .keys()
            .map(|k| k.as_str())
            .filter(|k| k.starts_with(prefix))
            .collect()
    } else if let Some((k, _)) = app.models.get_key_value(*model_part) {
        vec![k.as_str()]
    } else {
        s.hint(
            path,
            "policy.unknown_model",
            format!("`{pattern}`: app `{}` has no model `{model_part}`", app.app),
            did_you_mean(
                model_part,
                app.models.keys().map(|k| k.as_str()),
                "capabilities are <app>.<model>.<verb>",
            ),
        );
        return Some(vec![]);
    };
    if models.is_empty() {
        s.add(
            path,
            "policy.no_match",
            format!("`{pattern}` matches no model of app `{}`", app.app),
        );
    }
    if let Some(verb) = parts.get(2)
        && !verb.contains('*')
        && !STANDARD_VERBS.contains(verb)
        && !crate::validate_behaviour::IO_VERBS.contains(verb)
        && !app
            .workflows
            .values()
            .any(|w| w.transitions.contains_key(*verb))
    {
        let renamed = match *verb {
            "read" | "view" | "show" => Some("list or get"),
            "write" => Some("create or update"),
            "edit" => Some("update"),
            "remove" => Some("delete"),
            "add" => Some("create"),
            _ => None,
        };
        let close = suggest(verb, STANDARD_VERBS.iter().copied());
        if let Some(r) = renamed {
            s.hint(
                path,
                "policy.unknown_verb",
                format!("`{pattern}`: `{verb}` is not a capability verb"),
                format!("use {r}; verbs are {}", STANDARD_VERBS.join(", ")),
            );
        } else if let Some(c) = close {
            s.hint(
                path,
                "policy.unknown_verb",
                format!("`{pattern}`: unknown verb `{verb}`"),
                format!("did you mean `{c}`?"),
            );
        }
    }
    Some(models.into_iter().collect())
}

fn check_policies(app: &AppDef, base: &str, s: &mut Sink) {
    let Some(Value::Object(root)) = &app.policies else {
        return;
    };
    let file = format!("{base}/policies.yaml");
    for (section, list) in root {
        if section != "permit" && section != "forbid" {
            s.hint(
                format!("{file}/{section}"),
                "policy.unknown_section",
                format!("unknown section `{section}`"),
                "use `permit:` and `forbid:`",
            );
            continue;
        }
        let Some(rules) = list.as_array() else {
            continue;
        };
        for (i, rule) in rules.iter().enumerate() {
            let rp = format!("{file}/{section}/{i}");
            let Some(rule) = rule.as_object() else {
                continue;
            };
            let mut models: Vec<&str> = vec![];
            let mut scoped = false;
            if let Some(caps) = rule.get("capabilities").and_then(|c| c.as_array()) {
                for (j, c) in caps.iter().enumerate() {
                    let Some(pattern) = c.as_str() else { continue };
                    if let Some(ms) =
                        matched_models(app, pattern, &format!("{rp}/capabilities/{j}"), s)
                    {
                        scoped = true;
                        for m in ms {
                            if !models.contains(&m) {
                                models.push(m);
                            }
                        }
                    }
                }
            }
            if let Some(w) = rule.get("when") {
                check_when(app, w, &format!("{rp}/when"), &models, scoped, s);
            }
            if let Some(fl) = rule.get("fields") {
                check_mask(app, fl, &format!("{rp}/fields"), &models, scoped, s);
            }
        }
    }
}

fn check_when(app: &AppDef, w: &Value, path: &str, models: &[&str], scoped: bool, s: &mut Sink) {
    if let Some(o) = w.as_object()
        && o.len() == 1
        && let Some(owner) = o.get("owner")
    {
        if !owner.is_boolean() {
            s.hint(
                format!("{path}/owner"),
                "policy.bad_when",
                "`owner` must be true or false",
                "when: { owner: true }  = rows created by the caller",
            );
        }
        return;
    }
    let filter = match Filter::from_value(w) {
        Ok(f) => f,
        Err(e) => {
            s.hint(path, "policy.bad_when", e, "when: { owner: true }  or a filter like { field: stage, op: eq, value: won }; \"$user\" is the caller");
            return;
        }
    };
    if !scoped {
        return;
    }
    for mk in models {
        if let Some(m) = app.models.get(*mk) {
            let mut errs = vec![];
            filter.validate(m, path, &mut errs);
            for e in errs {
                s.push_unique(e);
            }
        }
    }
}

fn check_mask(app: &AppDef, fl: &Value, path: &str, models: &[&str], scoped: bool, s: &mut Sink) {
    let mut lists: Vec<(String, &Value)> = vec![];
    match fl {
        Value::Array(_) => lists.push((path.to_string(), fl)),
        Value::Object(o) => {
            for (k, v) in o {
                if matches!(k.as_str(), "allow" | "deny" | "read" | "write") {
                    lists.push((format!("{path}/{k}"), v));
                } else {
                    s.hint(
                        format!("{path}/{k}"),
                        "policy.bad_fields",
                        format!("unknown key `{k}`"),
                        "use allow, deny, read or write",
                    );
                }
            }
        }
        _ => {
            s.hint(
                path,
                "policy.bad_fields",
                "`fields` must be a list of field names or { allow, deny, read, write }",
                "fields: [name, email]",
            );
            return;
        }
    }
    for (p, list) in lists {
        let Some(items) = list.as_array() else {
            s.add(&p, "policy.bad_fields", "expected a list of field names");
            continue;
        };
        for (j, it) in items.iter().enumerate() {
            let Some(name) = it.as_str() else {
                s.add(
                    format!("{p}/{j}"),
                    "policy.bad_fields",
                    "field names are strings",
                );
                continue;
            };
            if !scoped {
                continue;
            }
            for mk in models {
                let Some(m) = app.models.get(*mk) else {
                    continue;
                };
                if !m.fields.contains_key(name) && !RESERVED.contains(&name) {
                    s.push_unique(
                        FieldError::new(
                            format!("{p}/{j}"),
                            "policy.unknown_field",
                            format!("model `{mk}` has no field `{name}`"),
                        )
                        .hint(did_you_mean(
                            name,
                            field_names(m),
                            "use a field of the matched models",
                        )),
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------- many apps

/// Cross-app checks over the full set of loaded apps: duplicate keys, `depends_on` targets,
/// dependency cycles, references to other apps' models, table-name collisions.
/// Per-app rules are in [`validate_app`]; run both.
pub fn validate_apps(apps: &[AppDef]) -> Result<()> {
    let mut s = Sink::default();
    let by_key: HashMap<&str, &AppDef> = apps.iter().map(|a| (a.app.as_str(), a)).collect();
    let mut seen = HashSet::new();
    for a in apps {
        let head = format!("apps/{}/app.yaml", a.app);
        if !seen.insert(a.app.as_str()) {
            s.add(
                format!("{head}/app"),
                "definition.duplicate_app",
                format!("app `{}` is defined twice", a.app),
            );
        }
        for (i, d) in a.depends_on.iter().enumerate() {
            if *d != a.app && is_valid_key(d) && !by_key.contains_key(d.as_str()) {
                s.hint(
                    format!("{head}/depends_on/{i}"),
                    "definition.unknown_app",
                    format!("app `{d}` is not installed"),
                    did_you_mean(
                        d,
                        by_key.keys().copied(),
                        "add the app folder or remove the dependency",
                    ),
                );
            }
        }
        for (mk, m) in &a.models {
            for (fk, f) in &m.fields {
                if !matches!(f.ty, FieldType::Ref | FieldType::Many2many) {
                    continue;
                }
                let Some(RefTarget::Other { app: oa, model: om }) =
                    f.to.as_deref().and_then(|t| RefTarget::parse(t, &a.app))
                else {
                    continue;
                };
                let tp = format!("apps/{}/models/{mk}.yaml/fields/{fk}/to", a.app);
                match by_key.get(oa.as_str()) {
                    None => s.hint(
                        tp,
                        "definition.unknown_app",
                        format!("app `{oa}` is not installed"),
                        did_you_mean(&oa, by_key.keys().copied(), "install it or fix the name"),
                    ),
                    Some(other) => {
                        if !a.depends_on.contains(&oa) {
                            s.hint(
                                &tp,
                                "definition.missing_dependency",
                                format!("`{}` uses app `{oa}` but does not depend on it", a.app),
                                format!("add `{oa}` to depends_on in app.yaml"),
                            );
                        }
                        if !other.models.contains_key(&om) {
                            s.hint(
                                tp,
                                "definition.unknown_model",
                                format!("app `{oa}` has no model `{om}`"),
                                did_you_mean(
                                    &om,
                                    other.models.keys().map(|k| k.as_str()),
                                    "check the model key",
                                ),
                            );
                        }
                    }
                }
            }
        }
    }

    // dependency cycles
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Open,
        Done,
    }
    fn visit<'a>(
        k: &'a str,
        by_key: &HashMap<&'a str, &'a AppDef>,
        marks: &mut HashMap<&'a str, Mark>,
        stack: &mut Vec<&'a str>,
        s: &mut Sink,
    ) {
        match marks.get(k) {
            Some(Mark::Done) => return,
            Some(Mark::Open) => {
                let at = stack.iter().position(|x| *x == k).unwrap_or(0);
                let mut cycle: Vec<&str> = stack[at..].to_vec();
                cycle.push(k);
                s.hint(
                    format!("apps/{k}/app.yaml/depends_on"),
                    "definition.dependency_cycle",
                    format!("dependency cycle: {}", cycle.join(" -> ")),
                    "remove one dependency to break the cycle",
                );
                return;
            }
            None => {}
        }
        marks.insert(k, Mark::Open);
        stack.push(k);
        if let Some(a) = by_key.get(k) {
            for d in &a.depends_on {
                if by_key.contains_key(d.as_str()) {
                    visit(d.as_str(), by_key, marks, stack, s);
                }
            }
        }
        stack.pop();
        marks.insert(k, Mark::Done);
    }
    let mut marks = HashMap::new();
    for a in apps {
        visit(a.app.as_str(), &by_key, &mut marks, &mut vec![], &mut s);
    }

    // table-name collisions across apps
    let mut tables: HashMap<String, String> = HashMap::new();
    for a in apps {
        for (mk, m) in &a.models {
            let mut names = vec![(a.table_name(mk), format!("{}.{mk}", a.app))];
            for (fk, f) in &m.fields {
                if f.ty == FieldType::Many2many {
                    names.push((
                        format!("{}__{fk}", a.table_name(mk)),
                        format!("{}.{mk}.{fk}", a.app),
                    ));
                }
            }
            for (t, who) in names {
                if let Some(prev) = tables.insert(t.clone(), who.clone()) {
                    s.hint(
                        format!("apps/{}/models/{mk}.yaml", a.app),
                        "definition.table_collision",
                        format!("`{who}` and `{prev}` both map to table `{t}`"),
                        "rename one model or app",
                    );
                }
            }
        }
    }
    s.finish()
}

/// Indices of `apps` in install order: every app after the apps it depends on. Unknown
/// dependencies are ignored; on a cycle the remaining order is the input order.
pub fn dependency_order(apps: &[AppDef]) -> Vec<usize> {
    let idx: HashMap<&str, usize> = apps
        .iter()
        .enumerate()
        .map(|(i, a)| (a.app.as_str(), i))
        .collect();
    let mut done = vec![false; apps.len()];
    let mut open = vec![false; apps.len()];
    let mut out = Vec::with_capacity(apps.len());
    fn go(
        i: usize,
        apps: &[AppDef],
        idx: &HashMap<&str, usize>,
        done: &mut [bool],
        open: &mut [bool],
        out: &mut Vec<usize>,
    ) {
        if done[i] || open[i] {
            return;
        }
        open[i] = true;
        for d in &apps[i].depends_on {
            if let Some(&j) = idx.get(d.as_str()) {
                go(j, apps, idx, done, open, out);
            }
        }
        open[i] = false;
        done[i] = true;
        out.push(i);
    }
    for i in 0..apps.len() {
        go(i, apps, &idx, &mut done, &mut open, &mut out);
    }
    out
}

/// Type of a column of `m` usable in queries: system columns or stored fields.
pub fn column_type(m: &ModelDef, name: &str) -> Option<FieldType> {
    if let Some(t) = system_column_type(name) {
        return Some(t);
    }
    m.fields.get(name).filter(|f| f.is_stored()).map(|f| f.ty)
}
