//! Validation of the M4 definitions: computed fields, workflows, reports, notification rules and
//! scheduled jobs. Same style as `validate.rs`: every problem gets an exact path, a stable code and
//! a hint.

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use sotun_types::is_valid_key;

use crate::behaviour::{GroupBy, MeasureOp, NotificationDef, ReportDef, WorkflowDef};
use crate::cron::Cron;
use crate::expr::{Expr, assignable};
use crate::types::{
    AppDef, FieldDef, FieldType, I18n, ModelDef, RESERVED, RefTarget, STANDARD_VERBS,
    system_column_type,
};
use crate::validate::{Sink, check_default, did_you_mean, field_names, i18n_empty};

/// Extra verbs every model gets besides the CRUD ones.
pub const IO_VERBS: &[&str] = &["export", "import"];

/// Every capability id the engine registers for `app`: CRUD, workflow transitions, import/export
/// and reports. Used to check job targets and policy patterns.
pub fn app_capabilities(app: &AppDef) -> Vec<String> {
    let mut out = vec![];
    for (mk, m) in &app.models {
        for v in STANDARD_VERBS {
            if *v != "restore" || m.archive {
                out.push(format!("{}.{mk}.{v}", app.app));
            }
        }
        for v in IO_VERBS {
            out.push(format!("{}.{mk}.{v}", app.app));
        }
        for w in app.workflows.values().filter(|w| &w.model == mk) {
            for tk in w.transitions.keys() {
                out.push(format!("{}.{mk}.{tk}", app.app));
            }
        }
    }
    for rk in app.reports.keys() {
        out.push(format!("{}.report.{rk}", app.app));
    }
    out
}

/// Notification channels a definition may name: `inbox` is the in-app list, `log` writes to the
/// server log, `email` (SMTP), `webhook` (signed POST) and `telegram` (Bot API) are delivered only when the operator
/// configures them (`SOTUN_SMTP_*`, `SOTUN_WEBHOOK_*`); otherwise their jobs fail with a clear
/// message. Keep in step with `sotun_notify`.
pub const BUILTIN_CHANNELS: &[&str] = &["inbox", "log", "email", "webhook", "telegram"];

// ------------------------------------------------------------------------------ computed fields

/// Checks of the `compute` / `stored` keys of one field (called from `check_field`).
pub(crate) fn check_compute(m: &ModelDef, fk: &str, f: &FieldDef, fp: &str, s: &mut Sink) {
    if f.stored && f.compute.is_none() {
        s.hint(
            format!("{fp}/stored"),
            "definition.not_applicable",
            "`stored` only applies to computed fields",
            "add `compute: \"<expression>\"`, or remove `stored`",
        );
    }
    let Some(src) = &f.compute else { return };
    if src.trim().is_empty() {
        return; // reported by the caller
    }
    let p = format!("{fp}/compute");
    let expr = match Expr::parse(src) {
        Ok(e) => e,
        Err(e) => {
            s.hint(
                &p,
                "definition.bad_compute",
                format!("{} (character {})", e.msg, e.pos + 1),
                "see the expression language in docs/definition-reference.md",
            );
            return;
        }
    };
    match expr.infer(m) {
        Err(e) => s.hint(
            &p,
            "definition.bad_compute",
            format!("{} (character {})", e.msg, e.pos + 1),
            "see the expression language in docs/definition-reference.md",
        ),
        Ok(ty) => {
            if !assignable(f.ty, ty) {
                s.hint(
                    &p,
                    "definition.bad_compute",
                    format!(
                        "the expression gives {}, but the field is {}",
                        ty.name(),
                        f.ty.as_str()
                    ),
                    "change the field type or the expression",
                );
            }
        }
    }
    for r in expr.refs() {
        if r == fk {
            s.add(
                &p,
                "definition.compute_cycle",
                "a computed field cannot read itself",
            );
        } else if f.stored
            && !m.fields.contains_key(r)
            && crate::types::system_column_type(r).is_some()
        {
            // id, version, created_at ... do not exist yet while a create is being calculated.
            s.hint(
                &p,
                "definition.bad_compute",
                format!("`{r}` is a system column, a stored field cannot read it"),
                "read a model field instead, or drop `stored` so it is computed on read",
            );
        } else if f.stored
            && let Some(o) = m.fields.get(r)
            && o.is_virtual_computed()
        {
            s.hint(
                &p,
                "definition.bad_compute",
                format!("`{r}` is computed on read, so a stored field cannot use it"),
                format!("add `stored: true` to `{r}`"),
            );
        }
    }
    if f.stored && expr.uses_now() {
        s.hint(
            &p,
            "definition.bad_compute",
            "a stored computed field cannot use today(), now() or user()",
            "those change without a write; drop `stored` so it is computed on read",
        );
    }
}

/// Cycles between computed fields (`a` reads `b`, `b` reads `a`).
pub(crate) fn check_compute_cycles(m: &ModelDef, mp: &str, s: &mut Sink) {
    let mut deps: HashMap<&str, Vec<String>> = HashMap::new();
    for (fk, f) in &m.fields {
        if let Some(src) = &f.compute
            && let Ok(e) = Expr::parse(src)
        {
            deps.insert(
                fk.as_str(),
                e.refs()
                    .iter()
                    .filter(|r| *r != fk && m.fields.get(*r).is_some_and(|o| o.compute.is_some()))
                    .cloned()
                    .collect(),
            );
        }
    }
    fn visit<'a>(
        k: &'a str,
        deps: &'a HashMap<&str, Vec<String>>,
        stack: &mut Vec<&'a str>,
        done: &mut HashSet<&'a str>,
        found: &mut Vec<Vec<String>>,
    ) {
        if done.contains(k) {
            return;
        }
        if let Some(i) = stack.iter().position(|x| *x == k) {
            found.push(stack[i..].iter().map(|x| x.to_string()).collect());
            return;
        }
        stack.push(k);
        for d in deps.get(k).into_iter().flatten() {
            visit(d.as_str(), deps, stack, done, found);
        }
        stack.pop();
        done.insert(k);
    }
    let mut found = vec![];
    let mut done = HashSet::new();
    let mut keys: Vec<&str> = deps.keys().copied().collect();
    keys.sort_unstable();
    for k in keys {
        visit(k, &deps, &mut vec![], &mut done, &mut found);
    }
    for cycle in found {
        let first = cycle[0].clone();
        s.hint(
            format!("{mp}/fields/{first}/compute"),
            "definition.compute_cycle",
            format!(
                "computed fields read each other in a circle: {} -> {first}",
                cycle.join(" -> ")
            ),
            "break the circle",
        );
    }
}

// ----------------------------------------------------------------------------------- workflows

pub(crate) fn check_workflows(app: &AppDef, base: &str, s: &mut Sink) {
    let mut by_model: HashMap<&str, &str> = HashMap::new();
    for (wk, w) in &app.workflows {
        let wp = format!("{base}/workflows/{wk}.yaml");
        if !is_valid_key(wk) {
            s.add(
                &wp,
                "definition.bad_key",
                format!("workflow key `{wk}` is invalid"),
            );
        }
        if let Some(prev) = by_model.insert(w.model.as_str(), wk.as_str()) {
            s.hint(
                format!("{wp}/model"),
                "workflow.duplicate",
                format!("model `{}` already has the workflow `{prev}`", w.model),
                "one workflow per model",
            );
        }
        check_workflow(app, &wp, w, s);
    }
}

fn check_workflow(app: &AppDef, wp: &str, w: &WorkflowDef, s: &mut Sink) {
    let Some(m) = app.models.get(&w.model) else {
        s.hint(
            format!("{wp}/model"),
            "definition.unknown_model",
            format!("no model `{}` in app `{}`", w.model, app.app),
            did_you_mean(
                &w.model,
                app.models.keys().map(|k| k.as_str()),
                "use the model key (its file name)",
            ),
        );
        return;
    };
    let Some(sf) = m.fields.get(&w.field) else {
        s.hint(
            format!("{wp}/field"),
            "definition.unknown_field",
            format!("model `{}` has no field `{}`", w.model, w.field),
            did_you_mean(&w.field, field_names(m), "use an enum field of the model"),
        );
        return;
    };
    if sf.ty != FieldType::Enum || sf.compute.is_some() {
        s.hint(
            format!("{wp}/field"),
            "workflow.bad_state_field",
            format!(
                "`{}` must be an enum field (it is {})",
                w.field,
                sf.ty.as_str()
            ),
            "the states are the `values` of an enum field",
        );
        return;
    }
    if !sf.readonly {
        s.hint(format!("{wp}/field"), "workflow.state_not_readonly", format!("`{}` must be `readonly: true`, else callers could change the state without a transition", w.field), "add `readonly: true` to the field");
    }
    match &sf.default {
        Some(Value::String(d)) if sf.values.contains(d) => {}
        _ => s.hint(
            format!("{wp}/field"),
            "workflow.no_initial_state",
            format!(
                "`{}` needs a `default` that is one of its values: the initial state",
                w.field
            ),
            "add `default: <first state>` to the field",
        ),
    }
    for (i, st) in w.final_states.iter().enumerate() {
        if !sf.values.contains(st) {
            s.hint(
                format!("{wp}/final/{i}"),
                "workflow.unknown_state",
                format!("`{st}` is not a value of `{}`", w.field),
                did_you_mean(
                    st,
                    sf.values.iter().map(|v| v.as_str()),
                    "use a value of the enum",
                ),
            );
        }
    }
    if w.transitions.is_empty() {
        s.hint(
            format!("{wp}/transitions"),
            "workflow.no_transitions",
            "a workflow needs at least one transition",
            "transitions: { submit: { from: draft, to: submitted } }",
        );
    }
    let taken: HashSet<&str> = STANDARD_VERBS
        .iter()
        .chain(IO_VERBS.iter())
        .copied()
        .collect();
    for (tk, t) in &w.transitions {
        let tp = format!("{wp}/transitions/{tk}");
        if !is_valid_key(tk) {
            s.hint(
                &tp,
                "definition.bad_key",
                format!("transition key `{tk}` is invalid"),
                "snake_case, e.g. `approve`",
            );
        } else if taken.contains(tk.as_str()) {
            s.hint(
                &tp,
                "workflow.reserved_verb",
                format!("`{tk}` is a built-in capability verb"),
                "pick another transition name",
            );
        }
        if let Some(ti) = &t.title
            && i18n_empty(ti)
        {
            s.add(
                format!("{tp}/title"),
                "definition.empty_title",
                "title is empty",
            );
        }
        // from / to
        let from = t.from.states();
        if from.is_empty() {
            s.add(
                format!("{tp}/from"),
                "workflow.unknown_state",
                "`from` is empty",
            );
        }
        if from.len() > 1 && t.from.is_any() {
            s.hint(
                format!("{tp}/from"),
                "workflow.bad_from",
                "`*` cannot be mixed with other states",
                "use `from: \"*\"` alone",
            );
        }
        for st in &from {
            if *st == "*" {
                continue;
            }
            if !sf.values.iter().any(|v| v == st) {
                s.hint(
                    format!("{tp}/from"),
                    "workflow.unknown_state",
                    format!("`{st}` is not a value of `{}`", w.field),
                    did_you_mean(
                        st,
                        sf.values.iter().map(|v| v.as_str()),
                        "use a value of the enum",
                    ),
                );
            } else if w.final_states.iter().any(|f| f == st) {
                s.hint(
                    format!("{tp}/from"),
                    "workflow.leaves_final",
                    format!("`{st}` is a final state; no transition may leave it"),
                    "remove it from `from`, or from `final`",
                );
            }
        }
        if !sf.values.contains(&t.to) {
            s.hint(
                format!("{tp}/to"),
                "workflow.unknown_state",
                format!("`{}` is not a value of `{}`", t.to, w.field),
                did_you_mean(
                    &t.to,
                    sf.values.iter().map(|v| v.as_str()),
                    "use a value of the enum",
                ),
            );
        }
        if let Some(e) = &t.event
            && !is_valid_key(e)
        {
            s.hint(
                format!("{tp}/event"),
                "definition.bad_key",
                format!("event name `{e}` is invalid"),
                "snake_case; it becomes <app>.<model>.<event>.v1",
            );
        }
        if t.event_name() == "transitioned" {
            s.hint(
                format!("{tp}/event"),
                "workflow.reserved_event",
                "`transitioned` is emitted for every transition already",
                "pick another event name",
            );
        }
        // guard
        if let Some(g) = &t.guard {
            let mut errs = vec![];
            g.validate(m, &format!("{tp}/guard"), &mut errs);
            s.0.extend(errs);
        }
        if t.guard_message.is_some() && t.guard.is_none() {
            s.add(
                format!("{tp}/guard_message"),
                "definition.not_applicable",
                "`guard_message` needs a `guard`",
            );
        }
        for (i, r) in t.roles.iter().enumerate() {
            if r.trim().is_empty() {
                s.add(
                    format!("{tp}/roles/{i}"),
                    "workflow.bad_role",
                    "a role name cannot be empty",
                );
            }
        }
        // require / accept / set
        for (i, f) in t.require.iter().enumerate() {
            match m.fields.get(f) {
                None => s.hint(
                    format!("{tp}/require/{i}"),
                    "definition.unknown_field",
                    format!("no field `{f}`"),
                    did_you_mean(f, field_names(m), "use a field of the model"),
                ),
                Some(o) if !o.is_stored() => s.hint(
                    format!("{tp}/require/{i}"),
                    "workflow.bad_field",
                    format!("`{f}` has no column, so it cannot be required"),
                    "require a stored field",
                ),
                Some(_) => {}
            }
        }
        for (i, f) in t.accept.iter().enumerate() {
            let p = format!("{tp}/accept/{i}");
            match m.fields.get(f) {
                None => s.hint(
                    p,
                    "definition.unknown_field",
                    format!("no field `{f}`"),
                    did_you_mean(f, field_names(m), "use a field of the model"),
                ),
                Some(_) if *f == w.field => s.hint(
                    p,
                    "workflow.bad_field",
                    "the state field cannot be accepted as input",
                    "the transition sets it",
                ),
                Some(o) if o.readonly || o.compute.is_some() || o.ty == FieldType::One2many => s
                    .hint(
                        p,
                        "workflow.bad_field",
                        format!("`{f}` is read-only or computed; callers cannot set it"),
                        "accept a writable field, or use `set`",
                    ),
                Some(_) => {}
            }
        }
        for (f, v) in &t.set {
            let p = format!("{tp}/set/{f}");
            let Some(o) = m.fields.get(f) else {
                s.hint(
                    p,
                    "definition.unknown_field",
                    format!("no field `{f}`"),
                    did_you_mean(f, field_names(m), "use a field of the model"),
                );
                continue;
            };
            if *f == w.field {
                s.hint(
                    p,
                    "workflow.bad_field",
                    "`set` cannot change the state field",
                    "the transition's `to` does that",
                );
            } else if !o.is_stored() || o.compute.is_some() {
                s.hint(
                    p,
                    "workflow.bad_field",
                    format!("`{f}` is computed or has no column"),
                    "set a stored field",
                );
            } else if let Value::String(src) = v
                && let Some(code) = src.strip_prefix('=')
            {
                match Expr::parse(code) {
                    Err(e) => s.hint(
                        &p,
                        "workflow.bad_expression",
                        format!("{} (character {})", e.msg, e.pos + 1),
                        "expression language: see docs/definition-reference.md",
                    ),
                    Ok(e) => match e.infer(m) {
                        Err(e) => s.hint(
                            &p,
                            "workflow.bad_expression",
                            format!("{} (character {})", e.msg, e.pos + 1),
                            "expression language: see docs/definition-reference.md",
                        ),
                        Ok(ty) if !assignable(o.ty, ty) => {
                            s.hint(
                                &p,
                                "workflow.bad_expression",
                                format!(
                                    "the expression gives {}, but `{f}` is {}",
                                    ty.name(),
                                    o.ty.as_str()
                                ),
                                "change the expression",
                            );
                        }
                        Ok(_) => {}
                    },
                }
            } else if !v.is_null() && o.ty != FieldType::Ref {
                if let Err(msg) = check_default(o, v) {
                    s.hint(
                        &p,
                        "workflow.bad_value",
                        msg.replace("default", "value"),
                        "use a literal of the field's type, or \"=expression\"",
                    );
                }
            } else if v.is_null() && o.required {
                s.hint(
                    &p,
                    "workflow.bad_value",
                    format!("`{f}` is required and cannot be set to null"),
                    "set a value",
                );
            }
        }
    }
}

// -------------------------------------------------------------------------------------- reports

fn column_ty(m: &ModelDef, name: &str) -> Option<FieldType> {
    system_column_type(name).or_else(|| m.fields.get(name).filter(|f| f.is_stored()).map(|f| f.ty))
}

pub(crate) fn check_reports(app: &AppDef, base: &str, s: &mut Sink) {
    for (rk, r) in &app.reports {
        let rp = format!("{base}/reports/{rk}.yaml");
        if !is_valid_key(rk) {
            s.add(
                &rp,
                "definition.bad_key",
                format!("report key `{rk}` is invalid"),
            );
        }
        if app.models.contains_key("report") {
            s.hint(
                &rp,
                "report.model_named_report",
                "a model named `report` clashes with the report capabilities `<app>.report.<key>`",
                "rename the model",
            );
        }
        check_report(app, &rp, r, s);
    }
}

fn check_report(app: &AppDef, rp: &str, r: &ReportDef, s: &mut Sink) {
    if let Some(t) = &r.title
        && i18n_empty(t)
    {
        s.add(
            format!("{rp}/title"),
            "definition.empty_title",
            "title is empty",
        );
    }
    let Some(m) = app.models.get(&r.model) else {
        s.hint(
            format!("{rp}/model"),
            "definition.unknown_model",
            format!("no model `{}` in app `{}`", r.model, app.app),
            did_you_mean(
                &r.model,
                app.models.keys().map(|k| k.as_str()),
                "use the model key (its file name)",
            ),
        );
        return;
    };
    if let Some(f) = &r.filter {
        let mut errs = vec![];
        f.validate(m, &format!("{rp}/filter"), &mut errs);
        s.0.extend(errs);
    }
    let mut cols: HashSet<String> = HashSet::new();
    for (i, g) in r.group_by.iter().enumerate() {
        let gp = format!("{rp}/group_by/{i}");
        let name = g.field();
        match column_ty(m, name) {
            None => s.hint(
                &gp,
                "report.bad_group",
                format!("`{name}` is not a stored field"),
                did_you_mean(name, field_names(m), "group by a stored field"),
            ),
            Some(FieldType::Json | FieldType::File) => s.add(
                &gp,
                "report.bad_group",
                format!("`{name}` cannot be grouped"),
            ),
            Some(t) => {
                if g.bucket().is_some() && !matches!(t, FieldType::Date | FieldType::Datetime) {
                    s.hint(
                        &gp,
                        "report.bad_bucket",
                        format!(
                            "`bucket` works on date and datetime fields, not {}",
                            t.as_str()
                        ),
                        "remove `bucket`, or group by a date field",
                    );
                }
            }
        }
        if let GroupBy::Bucket { alias: Some(a), .. } = g
            && !is_valid_key(a)
        {
            s.add(
                format!("{gp}/as"),
                "definition.bad_key",
                format!("column name `{a}` is invalid"),
            );
        }
        if !cols.insert(g.column()) {
            s.hint(
                &gp,
                "report.duplicate_column",
                format!("column `{}` appears twice", g.column()),
                "give one of them a different `as`",
            );
        }
    }
    if r.measures.is_empty() {
        s.hint(
            format!("{rp}/measures"),
            "report.no_measures",
            "a report needs at least one measure",
            "measures: { total: { op: sum, field: amount } }",
        );
    }
    for (mk, me) in &r.measures {
        let mp = format!("{rp}/measures/{mk}");
        if !is_valid_key(mk) {
            s.add(
                &mp,
                "definition.bad_key",
                format!("measure key `{mk}` is invalid"),
            );
        }
        if !cols.insert(mk.clone()) {
            s.hint(
                &mp,
                "report.duplicate_column",
                format!("column `{mk}` is already a group column or measure"),
                "measure keys must be unique and differ from group columns",
            );
        }
        match (me.op, &me.field) {
            (MeasureOp::Count, None) => {}
            (_, None) => s.hint(
                format!("{mp}/field"),
                "report.missing_field",
                format!("`{}` needs a `field`", me.op.as_str()),
                "add field: <stored field>",
            ),
            (op, Some(f)) => match column_ty(m, f) {
                None => s.hint(
                    format!("{mp}/field"),
                    "report.bad_field",
                    format!("`{f}` is not a stored field"),
                    did_you_mean(f, field_names(m), "use a stored field"),
                ),
                Some(t) => {
                    let ok = match op {
                        MeasureOp::Count | MeasureOp::CountDistinct => {
                            !matches!(t, FieldType::Json | FieldType::File)
                        }
                        MeasureOp::Sum | MeasureOp::Avg => t.is_numeric(),
                        MeasureOp::Min | MeasureOp::Max => {
                            t.is_numeric() || matches!(t, FieldType::Date | FieldType::Datetime)
                        }
                    };
                    if !ok {
                        s.hint(
                            format!("{mp}/field"),
                            "report.bad_field",
                            format!(
                                "`{}` cannot be applied to {} field `{f}`",
                                op.as_str(),
                                t.as_str()
                            ),
                            "sum and avg need a number; min and max a number or a date",
                        );
                    }
                }
            },
        }
    }
    for (i, key) in r.sort.iter().enumerate() {
        let name = key.strip_prefix('-').unwrap_or(key);
        if !cols.contains(name) {
            s.hint(
                format!("{rp}/sort/{i}"),
                "report.bad_sort",
                format!("`{name}` is not a column of the report"),
                "sort by a group column or a measure key; `-name` = descending",
            );
        }
    }
    if let Some(l) = r.limit
        && !(1..=10_000).contains(&l)
    {
        s.hint(
            format!("{rp}/limit"),
            "report.bad_limit",
            format!("limit {l} is out of range"),
            "1 to 10000",
        );
    }
}

// -------------------------------------------------------------------------------- notifications

/// Event kinds a model can emit, without the `<app>.<model>.` prefix and `.v1` suffix.
fn model_events(app: &AppDef, mk: &str, m: &ModelDef) -> Vec<String> {
    let mut ev: Vec<String> = ["created", "updated", "deleted", "imported", "transitioned"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if m.archive {
        ev.push("restored".into());
    }
    for w in app.workflows.values().filter(|w| w.model == mk) {
        for t in w.transitions.values() {
            let e = t.event_name().to_string();
            if !ev.contains(&e) {
                ev.push(e);
            }
        }
    }
    ev
}

/// `{name}` placeholders of a text.
pub fn placeholders(text: &str) -> Vec<&str> {
    let mut out = vec![];
    let mut rest = text;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        match after.find('}') {
            Some(j) => {
                out.push(&after[..j]);
                rest = &after[j + 1..];
            }
            None => break,
        }
    }
    out
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.chars().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

pub(crate) fn check_notifications(app: &AppDef, base: &str, s: &mut Sink) {
    for (nk, n) in &app.notifications {
        let np = format!("{base}/notifications/{nk}.yaml");
        if !is_valid_key(nk) {
            s.add(
                &np,
                "definition.bad_key",
                format!("notification key `{nk}` is invalid"),
            );
        }
        check_notification(app, &np, n, s);
    }
}

fn check_text(m: &ModelDef, t: &I18n, path: &str, s: &mut Sink) {
    let texts: Vec<&str> = match t {
        I18n::Plain(x) => vec![x.as_str()],
        I18n::Map(mm) => mm.values().map(|x| x.as_str()).collect(),
    };
    for x in texts {
        for ph in placeholders(x) {
            if !(RESERVED.contains(&ph)
                || m.fields.get(ph).is_some_and(|f| {
                    f.is_stored() && !matches!(f.ty, FieldType::Json | FieldType::File)
                }))
            {
                s.hint(
                    path,
                    "notification.bad_placeholder",
                    format!("`{{{ph}}}` is not a stored field of the model"),
                    did_you_mean(ph, field_names(m), "use {field_key}"),
                );
            }
        }
    }
}

fn check_notification(app: &AppDef, np: &str, n: &NotificationDef, s: &mut Sink) {
    let Some(m) = app.models.get(&n.model) else {
        s.hint(
            format!("{np}/model"),
            "definition.unknown_model",
            format!("no model `{}` in app `{}`", n.model, app.app),
            did_you_mean(
                &n.model,
                app.models.keys().map(|k| k.as_str()),
                "use the model key (its file name)",
            ),
        );
        return;
    };
    // the event
    let prefix = format!("{}.{}.", app.app, n.model);
    if let Some(p) = n.on.strip_suffix('*') {
        if !p.starts_with(&prefix) && !prefix.starts_with(p) || p.is_empty() {
            s.hint(
                format!("{np}/on"),
                "notification.bad_event",
                format!("`{}` does not match events of `{}`", n.on, n.model),
                format!("events of this model start with `{prefix}`"),
            );
        }
    } else if let Some(rest) = n.on.strip_prefix(&prefix) {
        let known = model_events(app, &n.model, m);
        match rest.strip_suffix(".v1") {
            Some(e) if known.iter().any(|k| k == e) => {}
            _ => {
                let names: Vec<String> = known.iter().map(|k| format!("{prefix}{k}.v1")).collect();
                s.hint(
                    format!("{np}/on"),
                    "notification.bad_event",
                    format!("model `{}` does not emit `{}`", n.model, n.on),
                    did_you_mean(
                        &n.on,
                        names.iter().map(|x| x.as_str()),
                        &format!("events: {}", names.join(", ")),
                    ),
                );
            }
        }
    } else {
        s.hint(
            format!("{np}/on"),
            "notification.bad_event",
            format!("`{}` is not an event of model `{}`", n.on, n.model),
            format!("events of this model start with `{prefix}`, e.g. `{prefix}created.v1`"),
        );
    }
    if let Some(w) = &n.when {
        let mut errs = vec![];
        w.validate(m, &format!("{np}/when"), &mut errs);
        s.0.extend(errs);
    }
    if n.to.is_empty() {
        s.hint(
            format!("{np}/to"),
            "notification.no_recipients",
            "`to` is empty",
            "to: [owner]  (a user field of the model, `created_by`, or a user id)",
        );
    }
    for (i, t) in n.to.iter().enumerate() {
        let tp = format!("{np}/to/{i}");
        if t == "created_by" || t == "updated_by" || is_uuid(t) {
            continue;
        }
        // A fixed e-mail address (`info@example.com`): only the `email` channel can deliver it.
        if is_fixed_address(t) && n.channel == "email" {
            continue;
        }
        if (t == "members" || t == "others")
            && !m.fields.contains_key(t)
            && matches!(n.channel.as_str(), "inbox" | "email")
        {
            continue;
        }
        match m.fields.get(t) {
            Some(f)
                if f.ty == FieldType::Ref
                    && matches!(
                        f.to.as_deref().and_then(|x| RefTarget::parse(x, &app.app)),
                        Some(RefTarget::User)
                    ) => {}
            Some(f) => s.hint(
                tp,
                "notification.bad_recipient",
                format!("`{t}` is {}, not a reference to a user", f.ty.as_str()),
                "use a field with `to: sotun.user`",
            ),
            None => s.hint(
                tp,
                "notification.bad_recipient",
                format!("`{t}` is not a field, `created_by`, `updated_by` or a user id"),
                did_you_mean(t, field_names(m), "use a user field of the model"),
            ),
        }
    }
    if !is_valid_key(&n.channel) {
        s.hint(
            format!("{np}/channel"),
            "definition.bad_key",
            format!("channel `{}` is invalid", n.channel),
            "`inbox`, `log`, `email`, `webhook` or `telegram`",
        );
    } else if !BUILTIN_CHANNELS.contains(&n.channel.as_str()) {
        // A channel nobody delivers would only fail later, inside a background job.
        s.hint(
            format!("{np}/channel"),
            "notification.unknown_channel",
            format!("channel `{}` is not available in this build", n.channel),
            "use `inbox` (in-app list), `log` (server log), `email`, `webhook` or `telegram` (these need server configuration)",
        );
    }
    if i18n_empty(&n.title) {
        s.add(
            format!("{np}/title"),
            "definition.empty_title",
            "title is empty",
        );
    }
    check_text(m, &n.title, &format!("{np}/title"), s);
    if let Some(b) = &n.body {
        check_text(m, b, &format!("{np}/body"), s);
    }
}

// ------------------------------------------------------------------------------------------ jobs

pub(crate) fn check_jobs(app: &AppDef, base: &str, s: &mut Sink) {
    if app.jobs.is_empty() {
        return;
    }
    let caps = app_capabilities(app);
    for (jk, j) in &app.jobs {
        let jp = format!("{base}/jobs/{jk}.yaml");
        if !is_valid_key(jk) {
            s.add(
                &jp,
                "definition.bad_key",
                format!("job key `{jk}` is invalid"),
            );
        }
        if let Err(e) = Cron::parse(&j.schedule) {
            s.hint(format!("{jp}/schedule"), "job.bad_schedule", e, "five fields in UTC: minute hour day-of-month month day-of-week, e.g. \"0 6 * * 1-5\"");
        }
        if let Some(o) = &j.utc_offset
            && let Err(e) = crate::cron::parse_offset(o)
        {
            s.hint(
                format!("{jp}/utc_offset"),
                "job.bad_offset",
                e,
                "e.g. +03:30",
            );
        }
        let id = &j.capability;
        if id.split('.').count() != 3 {
            s.hint(
                format!("{jp}/capability"),
                "job.bad_capability",
                format!("`{id}` is not a capability id"),
                "<app>.<model>.<verb>, e.g. crm.deal.expire_stale",
            );
        } else if id.starts_with(&format!("{}.", app.app)) && !caps.contains(id) {
            s.hint(
                format!("{jp}/capability"),
                "job.unknown_capability",
                format!("app `{}` has no capability `{id}`", app.app),
                did_you_mean(
                    id,
                    caps.iter().map(|c| c.as_str()),
                    "see docs/api.md for the capability list",
                ),
            );
        }
        if !j.input.is_object() {
            s.add(
                format!("{jp}/input"),
                "job.bad_input",
                "`input` must be an object",
            );
        }
        if let Some(t) = &j.title
            && i18n_empty(t)
        {
            s.add(
                format!("{jp}/title"),
                "definition.empty_title",
                "title is empty",
            );
        }
    }
}

/// `local@domain` without whitespace or control characters: a fixed recipient address of a notification rule.
fn is_fixed_address(t: &str) -> bool {
    let Some((local, domain)) = t.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && domain.contains('.')
        && !domain.contains('@')
        && !t.chars().any(|c| c.is_whitespace() || c.is_control())
}
