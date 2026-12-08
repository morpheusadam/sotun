//! Reads `apps/<app>/` from disk. Every file is parsed on its own so that one run reports the
//! problems of all files, each with a path such as `apps/crm/models/lead.yaml/fields/amount/type`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sotun_types::{Error, FieldError, Result};

use crate::behaviour::{JobDef, NotificationDef, ReportDef, WorkflowDef};
use crate::plugin::{MAX_MODULE_BYTES, PluginDef};
use crate::types::{AppDef, ModelDef, ViewDef};
use crate::util::suggest;
use crate::validate_plugins::is_module_path;

/// Load `app.yaml`, `models/*.yaml`, `views/*.yaml`, `workflows/*.yaml`, `reports/*.yaml`,
/// `notifications/*.yaml`, `jobs/*.yaml`, `plugins/*.yaml` (and the WASM modules they name) and
/// `policies.yaml` of one app folder.
///
/// All syntax and shape errors (unknown keys and types, wrong value kinds, missing fields) are
/// collected and returned together as one `422 validation.failed`. Semantic checks (references,
/// defaults, ...) are the job of [`crate::validate_app`].
pub fn load_app(dir: &Path) -> Result<AppDef> {
    let base = norm(dir);
    let (files, errs) = collect_files(dir, &base)?;
    load_files(&files, &base, errs, Some(dir))
}

/// Read the WASM module of every plugin of `app` from `dir/plugins/` (the app folder `dir`).
/// [`load_app_files`] takes text only, so an app loaded from text has no module bytes; this
/// fills them from an app folder on disk, with the same checks and errors as [`load_app`]
/// (paths start with `base`).
pub fn load_plugin_modules(app: &mut AppDef, dir: &Path, base: &str) -> Result<()> {
    let mut errs = vec![];
    load_modules(app, dir, base, &mut errs);
    if errs.is_empty() {
        Ok(())
    } else {
        Err(Error::validation(errs))
    }
}

/// The definition files of one app folder as text, keyed by relative path (`app.yaml`,
/// `models/lead.yaml`, `policies.yaml`, ...): exactly what [`load_app`] reads and what
/// [`load_app_files`] takes. Fails with `definition.app_missing` without `app.yaml`.
pub fn read_app_files(dir: &Path) -> Result<BTreeMap<String, String>> {
    let (files, errs) = collect_files(dir, &norm(dir))?;
    if errs.is_empty() {
        Ok(files)
    } else {
        Err(Error::validation(errs))
    }
}

fn collect_files(dir: &Path, base: &str) -> Result<(BTreeMap<String, String>, Vec<FieldError>)> {
    let app_file = dir.join("app.yaml");
    let src = std::fs::read_to_string(&app_file).map_err(|e| {
        Error::not_found("definition.app_missing").detail(format!("{}: {e}", norm(&app_file)))
    })?;
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    let mut errs: Vec<FieldError> = vec![];
    files.insert("app.yaml".into(), src);
    for sub in GROUPS {
        for f in yaml_files(&dir.join(sub)) {
            let name = f.file_name().and_then(|s| s.to_str()).unwrap_or_default();
            match std::fs::read_to_string(&f) {
                Ok(text) => {
                    files.insert(format!("{sub}/{name}"), text);
                }
                Err(e) => errs.push(FieldError::new(
                    format!("{base}/{sub}/{name}"),
                    "definition.read_failed",
                    e.to_string(),
                )),
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(dir.join("policies.yaml")) {
        files.insert("policies.yaml".into(), text);
    } else if dir.join("policies.yaml").exists() {
        errs.push(FieldError::new(
            format!("{base}/policies.yaml"),
            "definition.read_failed",
            "cannot read the file",
        ));
    }
    Ok((files, errs))
}

/// The sub-folders of an app definition that hold one YAML file per definition. The WASM
/// modules beside `plugins/*.yaml` are binary and never part of the text bundle.
const GROUPS: [&str; 7] = [
    "models",
    "views",
    "workflows",
    "reports",
    "notifications",
    "jobs",
    "plugins",
];

/// Load an app from text instead of from disk: `files` maps a relative path (`app.yaml`,
/// `models/lead.yaml`, `policies.yaml`, ...) to its YAML text. Same parsing and the same located
/// errors as [`load_app`] (paths start with `base`); a path that is not part of an app
/// definition is reported as `definition.unknown_file` instead of being ignored. Plugin
/// definitions are parsed but their modules are not read (see [`load_plugin_modules`]).
pub fn load_app_files(files: &BTreeMap<String, String>, base: &str) -> Result<AppDef> {
    let mut errs: Vec<FieldError> = vec![];
    for path in files.keys() {
        if !known_file(path) {
            errs.push(
                FieldError::new(
                    format!("{base}/{path}"),
                    "definition.unknown_file",
                    format!("`{path}` is not a definition file"),
                )
                .hint(
                    "use app.yaml, policies.yaml, or <models|views|workflows|reports|notifications|jobs|plugins>/<key>.yaml (relative paths, one level deep)",
                ),
            );
        }
    }
    // `lead.yaml` and `lead.yml` are the same definition twice: the loader would keep one of
    // them and silently ignore the other.
    let mut seen: std::collections::BTreeMap<String, &str> = std::collections::BTreeMap::new();
    for path in files.keys() {
        if let Some(stem) = path
            .strip_suffix(".yaml")
            .or_else(|| path.strip_suffix(".yml"))
            && let Some(first) = seen.insert(stem.to_string(), path)
        {
            errs.push(
                FieldError::new(
                    format!("{base}/{path}"),
                    "definition.duplicate_file",
                    format!("`{path}` and `{first}` define the same thing"),
                )
                .hint("keep one file per definition and use the `.yaml` extension"),
            );
        }
    }
    load_files(files, base, errs, None)
}

fn known_file(path: &str) -> bool {
    if path == "app.yaml" || path == "policies.yaml" {
        return true;
    }
    let mut parts = path.split('/');
    let (Some(dir), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let stem = name
        .strip_suffix(".yaml")
        .or_else(|| name.strip_suffix(".yml"));
    GROUPS.contains(&dir) && stem.is_some_and(|s| !s.is_empty() && !s.starts_with('.'))
}

/// The YAML files of one group (`models`, ...) as `(key, file shown in errors, text)`.
fn group<'a>(
    files: &'a BTreeMap<String, String>,
    sub: &str,
) -> impl Iterator<Item = (String, String, &'a str)> + 'a {
    let prefix = format!("{sub}/");
    files.iter().filter_map(move |(path, text)| {
        let name = path.strip_prefix(&prefix)?;
        let stem = name
            .strip_suffix(".yaml")
            .or_else(|| name.strip_suffix(".yml"))?;
        if stem.contains('/') {
            return None;
        }
        Some((stem.to_string(), path.clone(), text.as_str()))
    })
}

fn load_group<T: DeserializeOwned>(
    files: &BTreeMap<String, String>,
    sub: &str,
    base: &str,
    errs: &mut Vec<FieldError>,
) -> IndexMap<String, T> {
    let mut out = IndexMap::new();
    for (key, path, text) in group(files, sub) {
        if let Some(v) = parse::<T>(text, &format!("{base}/{path}"), errs) {
            out.insert(key, v);
        }
    }
    out
}

/// `dir`: the app folder the plugin modules are read from; `None` for an app given as text.
fn load_files(
    files: &BTreeMap<String, String>,
    base: &str,
    mut errs: Vec<FieldError>,
    dir: Option<&Path>,
) -> Result<AppDef> {
    let Some(src) = files.get("app.yaml") else {
        return Err(Error::not_found("definition.app_missing")
            .detail(format!("{base}/app.yaml is missing")));
    };
    let app = parse::<AppDef>(src, &format!("{base}/app.yaml"), &mut errs);
    let models = load_group::<ModelDef>(files, "models", base, &mut errs);
    let views = load_group::<ViewDef>(files, "views", base, &mut errs);
    let workflows = load_group::<WorkflowDef>(files, "workflows", base, &mut errs);
    let reports = load_group::<ReportDef>(files, "reports", base, &mut errs);
    let notifications = load_group::<NotificationDef>(files, "notifications", base, &mut errs);
    let jobs = load_group::<JobDef>(files, "jobs", base, &mut errs);
    let plugins = load_group::<PluginDef>(files, "plugins", base, &mut errs);
    let policies = files
        .get("policies.yaml")
        .and_then(|t| parse_policies(t, &format!("{base}/policies.yaml"), &mut errs));

    let Some(mut app) = app else {
        return Err(Error::validation(errs));
    };
    for (k, m) in models {
        if app.models.contains_key(&k) {
            errs.push(
                FieldError::new(
                    format!("{base}/models/{k}.yaml"),
                    "definition.duplicate_model",
                    format!("model `{k}` is also defined inline in app.yaml"),
                )
                .hint("keep the model in one place: either app.yaml or models/<key>.yaml"),
            );
        } else {
            app.models.insert(k, m);
        }
    }
    for (k, v) in views {
        if app.views.contains_key(&k) {
            errs.push(FieldError::new(
                format!("{base}/views/{k}.yaml"),
                "definition.duplicate_view",
                format!("view `{k}` is also defined inline in app.yaml"),
            ));
        } else {
            app.views.insert(k, v);
        }
    }
    merge(
        &mut app.workflows,
        workflows,
        base,
        "workflows",
        "workflow",
        &mut errs,
    );
    merge(
        &mut app.reports,
        reports,
        base,
        "reports",
        "report",
        &mut errs,
    );
    merge(
        &mut app.notifications,
        notifications,
        base,
        "notifications",
        "notification",
        &mut errs,
    );
    merge(&mut app.jobs, jobs, base, "jobs", "job", &mut errs);
    merge(
        &mut app.plugins,
        plugins,
        base,
        "plugins",
        "plugin",
        &mut errs,
    );
    if let Some(dir) = dir {
        load_modules(&mut app, dir, base, &mut errs);
    }
    app.policies = policies;
    if errs.is_empty() {
        Ok(app)
    } else {
        Err(Error::validation(errs))
    }
}

/// Read the module of every plugin (`module:` is relative to the app's `plugins/` folder).
/// A bad path is left for the validator; a missing or oversized file is reported here.
fn load_modules(app: &mut AppDef, dir: &Path, base: &str, errs: &mut Vec<FieldError>) {
    for (k, p) in app.plugins.iter_mut() {
        if !is_module_path(&p.module) {
            continue;
        }
        let at = format!("{base}/plugins/{k}.yaml/module");
        let file = dir.join("plugins").join(&p.module);
        match read_module(dir, &file) {
            Ok(bytes) => p.wasm = Some(std::sync::Arc::new(bytes)),
            Err(ModuleError::TooLarge) => errs.push(FieldError::new(
                at,
                "plugin.module_too_large",
                format!(
                    "`{}` is over the limit of {MAX_MODULE_BYTES} bytes",
                    p.module
                ),
            )),
            Err(ModuleError::Outside) => errs.push(
                FieldError::new(
                    at,
                    "plugin.module_invalid_path",
                    format!("`{}` resolves outside the app's plugins/ folder", p.module),
                )
                .hint("a symlink may not point out of plugins/"),
            ),
            Err(ModuleError::Missing(e)) => errs.push(
                FieldError::new(
                    at,
                    "plugin.module_missing",
                    format!("cannot read `{}`: {e}", norm(&file)),
                )
                .hint("put the .wasm or .wat file in the app's plugins/ folder"),
            ),
        }
    }
}
enum ModuleError {
    TooLarge,
    Outside,
    Missing(std::io::Error),
}
/// Read one module file. It must resolve (symlinks followed) to a place inside the app's
/// `plugins/` folder, and at most `MAX_MODULE_BYTES + 1` bytes are ever read from the opened file,
/// so a file that grows between a size check and the read cannot exhaust memory.
fn read_module(dir: &Path, file: &Path) -> std::result::Result<Vec<u8>, ModuleError> {
    use std::io::Read;
    let root = dir
        .join("plugins")
        .canonicalize()
        .map_err(ModuleError::Missing)?;
    let real = file.canonicalize().map_err(ModuleError::Missing)?;
    if !real.starts_with(&root) || !real.is_file() {
        return Err(ModuleError::Outside);
    }
    let f = std::fs::File::open(&real).map_err(ModuleError::Missing)?;
    let mut bytes = Vec::new();
    f.take(MAX_MODULE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(ModuleError::Missing)?;
    if bytes.len() as u64 > MAX_MODULE_BYTES {
        return Err(ModuleError::TooLarge);
    }
    Ok(bytes)
}

/// Move file-based definitions into the app; a key that is also defined inline is an error.
fn merge<T>(
    into: &mut IndexMap<String, T>,
    from: IndexMap<String, T>,
    base: &str,
    dir: &str,
    what: &str,
    errs: &mut Vec<FieldError>,
) {
    for (k, v) in from {
        if into.contains_key(&k) {
            errs.push(
                FieldError::new(
                    format!("{base}/{dir}/{k}.yaml"),
                    format!("definition.duplicate_{what}"),
                    format!("{what} `{k}` is also defined inline in app.yaml"),
                )
                .hint(format!(
                    "keep the {what} in one place: either app.yaml or {dir}/<key>.yaml"
                )),
            );
        } else {
            into.insert(k, v);
        }
    }
}

/// Forward-slash path text, the same on every platform.
pub fn norm(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

fn yaml_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "yaml" || x == "yml"))
        .collect();
    files.sort();
    files
}

fn parse_policies(src: &str, shown: &str, errs: &mut Vec<FieldError>) -> Option<Value> {
    match serde_yaml::from_str::<Value>(src) {
        Ok(Value::Null) => None,
        Ok(v) => Some(v),
        Err(e) => {
            let at = e
                .location()
                .map(|l| format!(" (line {})", l.line()))
                .unwrap_or_default();
            errs.push(
                FieldError::new(
                    shown,
                    "definition.parse",
                    format!("{}{at}", strip_location(&e.to_string())),
                )
                .hint("policies.yaml must be valid YAML with `permit:` and `forbid:` lists"),
            );
            None
        }
    }
}

/// Parse one YAML document into `T`, turning failures into a located [`FieldError`].
fn parse<T: DeserializeOwned>(src: &str, file: &str, errs: &mut Vec<FieldError>) -> Option<T> {
    let de = serde_yaml::Deserializer::from_str(src);
    match serde_path_to_error::deserialize::<_, T>(de) {
        Ok(v) => Some(v),
        Err(e) => {
            errs.push(to_field_error(file, &e));
            None
        }
    }
}

fn strip_location(msg: &str) -> String {
    match msg.rfind(" at line ") {
        Some(i) => msg[..i].to_string(),
        None => msg.to_string(),
    }
}

/// serde_yaml writes a nested error as `models.note.fields.title.type: unknown variant ...`.
/// The path is already taken from serde_path_to_error, so drop that prefix; otherwise the
/// message no longer starts with the serde phrase and the "did you mean" hint is lost.
/// A prefix is a run without spaces or backticks before the first `: ` (serde's own phrases,
/// such as `invalid type: map`, contain a space and are kept).
fn strip_yaml_path(msg: &str) -> &str {
    match msg.split_once(": ") {
        Some((head, tail)) if !head.is_empty() && !head.contains([' ', '`']) => tail,
        _ => msg,
    }
}

/// Text between backticks, in order: ``unknown field `x`, expected one of `a`, `b` `` gives x, a, b.
fn ticked(msg: &str) -> Vec<&str> {
    msg.split('`').skip(1).step_by(2).collect()
}

fn segment_text(s: &serde_path_to_error::Segment) -> Option<String> {
    use serde_path_to_error::Segment;
    match s {
        Segment::Seq { index } => Some(index.to_string()),
        Segment::Map { key } => Some(key.clone()),
        Segment::Enum { variant } => Some(variant.clone()),
        _ => None,
    }
}

fn to_field_error(file: &str, e: &serde_path_to_error::Error<serde_yaml::Error>) -> FieldError {
    let segs: Vec<String> = e.path().iter().filter_map(segment_text).collect();
    let mut path = file.to_string();
    for s in &segs {
        path.push('/');
        path.push_str(s);
    }
    let inner = e.inner();
    let raw = strip_yaml_path(&strip_location(&inner.to_string())).to_string();
    let line = inner
        .location()
        .map(|l| format!(" (line {})", l.line()))
        .unwrap_or_default();
    let toks = ticked(&raw);

    if raw.starts_with("unknown field `")
        && let Some(name) = toks.first()
    {
        let allowed: Vec<&str> = toks.iter().skip(1).copied().collect();
        let hint = match suggest(name, allowed.iter().copied()) {
            Some(s) => format!("did you mean `{s}`?"),
            None if allowed.is_empty() => "this place takes no keys".to_string(),
            None => format!("allowed keys: {}", allowed.join(", ")),
        };
        // serde_path_to_error already ends the path at the unknown key itself.
        let at = if segs.last().is_some_and(|s| s == name) {
            path.clone()
        } else {
            format!("{path}/{name}")
        };
        return FieldError::new(
            at,
            "definition.unknown_field",
            format!("unknown key `{name}`{line}"),
        )
        .hint(hint);
    }
    if raw.starts_with("unknown variant `")
        && let Some(name) = toks.first()
    {
        let allowed: Vec<&str> = toks.iter().skip(1).copied().collect();
        let last_is_type = segs.last().is_some_and(|s| s == "type");
        let code = if last_is_type {
            "definition.unknown_type"
        } else {
            "definition.unknown_value"
        };
        let hint = match suggest(name, allowed.iter().copied()) {
            Some(s) => format!("did you mean `{s}`?"),
            None => format!("use one of: {}", allowed.join(", ")),
        };
        return FieldError::new(path, code, format!("`{name}` is not allowed here{line}"))
            .hint(hint);
    }
    if raw.starts_with("missing field `")
        && let Some(name) = toks.first()
    {
        return FieldError::new(
            format!("{path}/{name}"),
            "definition.missing_field",
            format!("missing required key `{name}`{line}"),
        )
        .hint(format!("add `{name}:`"));
    }
    if raw.starts_with("invalid type") || raw.starts_with("invalid value") {
        return FieldError::new(path, "definition.wrong_type", format!("{raw}{line}")).hint("check the kind of value (text, number, list, map) against docs/definition-reference.md");
    }
    FieldError::new(path, "definition.parse", format!("{raw}{line}"))
        .hint("fix the YAML; see docs/definition-reference.md")
}
