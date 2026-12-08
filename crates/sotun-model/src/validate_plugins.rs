//! Checks of `plugins/*.yaml` (M8). Every error has a stable `plugin.*` code and an exact path.
//! Compiling the module is not done here (this crate has no WASM runtime): `sotun validate` and
//! the server do it with `sotun-wasm` and report `plugin.module_invalid` with the same paths.

use std::collections::HashSet;

use sotun_types::is_valid_key;

use crate::plugin::{
    HookDef, MAX_FUEL, MAX_HOOKS, MAX_MEMORY_MB, MAX_READS, MAX_TIMEOUT_MS, PLUGIN_ABI, Phase,
};
use crate::types::{AppDef, RESERVED, STANDARD_VERBS};
use crate::validate::{Sink, did_you_mean, i18n_empty};

/// Longest error code, message and export name a plugin may use.
pub const MAX_CODE_LEN: usize = 64;

/// An exported function name: `[A-Za-z_][A-Za-z0-9_]*`, at most 64 characters.
pub fn is_export_name(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some(f) if f.is_ascii_alphabetic() || f == '_')
        && s.len() <= 64
        && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
}

/// A plugin error code: `plugin.` followed by `[a-z0-9_.]`, at most 64 characters.
pub fn is_plugin_code(s: &str) -> bool {
    s.len() > "plugin.".len()
        && s.len() <= MAX_CODE_LEN
        && s.starts_with("plugin.")
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.')
}

/// A module path: a plain relative file name inside `plugins/`, `.wasm` or `.wat`.
pub fn is_module_path(s: &str) -> bool {
    let ok_ext = s.ends_with(".wasm") || s.ends_with(".wat");
    ok_ext
        && s.len() <= 120
        && !s.starts_with('/')
        && !s.contains('\\')
        && !s.contains(':')
        && s.split('/').all(|p| !p.is_empty() && p != "." && p != "..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'))
}

pub(crate) fn check_plugins(app: &AppDef, base: &str, s: &mut Sink) {
    for (pk, p) in &app.plugins {
        let pp = format!("{base}/plugins/{pk}.yaml");
        if !is_valid_key(pk) {
            s.add(
                &pp,
                "definition.bad_key",
                format!("plugin key `{pk}` is invalid"),
            );
        }
        if let Some(t) = &p.title
            && i18n_empty(t)
        {
            s.add(
                format!("{pp}/title"),
                "definition.empty_title",
                "title is empty",
            );
        }
        if p.abi != PLUGIN_ABI {
            s.hint(
                format!("{pp}/abi"),
                "plugin.bad_abi",
                format!("this engine speaks plugin ABI {PLUGIN_ABI}, not {}", p.abi),
                format!("set `abi: {PLUGIN_ABI}` and build the module against ABI {PLUGIN_ABI} (docs/plugins.md)"),
            );
        }
        if !is_module_path(&p.module) {
            s.hint(
                format!("{pp}/module"),
                "plugin.bad_module_path",
                format!("`{}` is not a usable module path", p.module),
                "a file name ending in .wasm or .wat inside the app's plugins/ folder; no `..`, no absolute path",
            );
        }
        check_limits(&pp, p, s);

        let mut seen = HashSet::new();
        for (i, m) in p.reads.iter().enumerate() {
            let path = format!("{pp}/reads/{i}");
            if !app.models.contains_key(m) {
                s.hint(
                    &path,
                    "plugin.unknown_model",
                    format!("app `{}` has no model `{m}`", app.app),
                    did_you_mean(
                        m,
                        app.models.keys().map(|k| k.as_str()),
                        "plugins read models of their own app only",
                    ),
                );
            } else if !seen.insert(m.as_str()) {
                s.add(
                    &path,
                    "plugin.duplicate_read",
                    format!("`{m}` is listed twice"),
                );
            }
        }

        for (code, msg) in &p.errors {
            let path = format!("{pp}/errors/{code}");
            if !is_plugin_code(code) {
                s.hint(
                    &path,
                    "plugin.bad_error_code",
                    format!("`{code}` is not a valid plugin error code"),
                    "`plugin.` then lower-case letters, digits, `_` or `.`; at most 64 characters",
                );
            }
            if i18n_empty(msg) {
                s.add(&path, "plugin.empty_message", "the message is empty");
            }
        }

        if p.hooks.is_empty() {
            s.hint(
                format!("{pp}/hooks"),
                "plugin.no_hooks",
                "the plugin declares no hooks",
                "list at least one hook: { model, on, phase, run }",
            );
        }
        if p.hooks.len() > MAX_HOOKS {
            s.add(
                format!("{pp}/hooks"),
                "plugin.too_many_hooks",
                format!("at most {MAX_HOOKS} hooks per plugin"),
            );
        }
        let mut seen_hooks = HashSet::new();
        for (i, h) in p.hooks.iter().enumerate() {
            let hp = format!("{pp}/hooks/{i}");
            check_hook(app, &hp, h, s);
            let key = (h.model.clone(), h.on.clone(), h.phase, h.run.clone());
            if !seen_hooks.insert(key) {
                s.add(
                    &hp,
                    "plugin.duplicate_hook",
                    "the same model, event, phase and function are listed twice",
                );
            }
        }
    }
}

fn check_limits(pp: &str, p: &crate::plugin::PluginDef, s: &mut Sink) {
    let l = &p.limits;
    let mut range = |name: &str, v: Option<u64>, max: u64| {
        if let Some(v) = v
            && (v < 1 || v > max)
        {
            s.hint(
                format!("{pp}/limits/{name}"),
                "plugin.bad_limit",
                format!("`{name}` must be between 1 and {max}, not {v}"),
                "the engine caps every plugin; ask for what the hook really needs",
            );
        }
    };
    range("fuel", l.fuel, MAX_FUEL);
    range("timeout_ms", l.timeout_ms, MAX_TIMEOUT_MS);
    range("memory_mb", l.memory_mb, MAX_MEMORY_MB);
    if let Some(r) = l.max_reads
        && r > MAX_READS
    {
        s.add(
            format!("{pp}/limits/max_reads"),
            "plugin.bad_limit",
            format!("`max_reads` must be between 0 and {MAX_READS}, not {r}"),
        );
    }
}

fn check_hook(app: &AppDef, hp: &str, h: &HookDef, s: &mut Sink) {
    if !is_export_name(&h.run) {
        s.hint(
            format!("{hp}/run"),
            "plugin.bad_export",
            format!("`{}` is not an exported function name", h.run),
            "letters, digits and `_`, not starting with a digit; at most 64 characters",
        );
    }
    let Some(model) = app.models.get(&h.model) else {
        s.hint(
            format!("{hp}/model"),
            "plugin.unknown_model",
            format!("app `{}` has no model `{}`", app.app, h.model),
            did_you_mean(
                &h.model,
                app.models.keys().map(|k| k.as_str()),
                "hooks attach to models of their own app",
            ),
        );
        return;
    };
    let transitions: Vec<&str> = app
        .workflows
        .values()
        .filter(|w| w.model == h.model)
        .flat_map(|w| w.transitions.keys().map(|k| k.as_str()))
        .collect();
    let is_verb =
        STANDARD_VERBS.contains(&h.on.as_str()) && !matches!(h.on.as_str(), "list" | "get");
    if !is_verb && !transitions.contains(&h.on.as_str()) {
        let mut options: Vec<&str> = vec!["create", "update", "delete"];
        if model.archive {
            options.push("restore");
        }
        options.extend(transitions.iter().copied());
        s.hint(
            format!("{hp}/on"),
            "plugin.unknown_event",
            format!(
                "`{}` is neither a write verb nor a transition of `{}`",
                h.on, h.model
            ),
            format!("one of: {}", options.join(", ")),
        );
    } else if h.on == "restore" && !model.archive {
        s.hint(
            format!("{hp}/on"),
            "plugin.unknown_event",
            format!("`{}` has `archive: false`, so it has no restore", h.model),
            "hook `delete` instead",
        );
    }

    if h.writes.is_empty() {
        return;
    }
    if h.phase == Phase::After {
        s.hint(
            format!("{hp}/writes"),
            "plugin.writes_after",
            "an `after` hook runs when the record is already stored and cannot set fields",
            "move the hook to `phase: before`",
        );
        return;
    }
    if matches!(h.on.as_str(), "delete" | "restore") {
        s.hint(
            format!("{hp}/writes"),
            "plugin.writes_unsupported",
            format!(
                "`{}` writes no field values, so a hook on it cannot set any",
                h.on
            ),
            "drop `writes`, or hook `update`",
        );
        return;
    }
    let mut seen = HashSet::new();
    for (i, w) in h.writes.iter().enumerate() {
        let path = format!("{hp}/writes/{i}");
        if !seen.insert(w.as_str()) {
            s.add(
                &path,
                "plugin.duplicate_write",
                format!("`{w}` is listed twice"),
            );
            continue;
        }
        let Some(f) = model.fields.get(w) else {
            let why = if RESERVED.contains(&w.as_str()) {
                format!("`{w}` is a system column; plugins cannot write it")
            } else {
                format!("model `{}` has no field `{w}`", h.model)
            };
            s.hint(
                &path,
                "plugin.unknown_field",
                why,
                did_you_mean(
                    w,
                    model.fields.keys().map(|k| k.as_str()),
                    "name a stored field of the hooked model",
                ),
            );
            continue;
        };
        if f.compute.is_some() || !f.is_stored() {
            s.hint(
                &path,
                "plugin.field_not_writable",
                format!("`{w}` is computed or has no column; the engine fills it"),
                "name a plain stored field",
            );
        } else if app
            .workflows
            .values()
            .any(|wf| wf.model == h.model && wf.field == *w)
        {
            s.hint(
                &path,
                "plugin.field_not_writable",
                format!("`{w}` is the workflow state; only transitions move it"),
                "name another field",
            );
        }
    }
}
