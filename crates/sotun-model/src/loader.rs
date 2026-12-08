//! Reads `apps/<app>/` from disk. Every file is parsed on its own so that one run reports the
//! problems of all files, each with a path such as `apps/crm/models/lead.yaml/fields/amount/type`.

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
    let app_file = dir.join("app.yaml");
    let src = std::fs::read_to_string(&app_file).map_err(|e| {
        Error::not_found("definition.app_missing").detail(format!("{}: {e}", norm(&app_file)))
    })?;

    let mut errs: Vec<FieldError> = vec![];
    let app = parse::<AppDef>(&src, &format!("{base}/app.yaml"), &mut errs);
    let models = load_dir::<ModelDef>(&dir.join("models"), &format!("{base}/models"), &mut errs);
    let views = load_dir::<ViewDef>(&dir.join("views"), &format!("{base}/views"), &mut errs);
    let workflows = load_dir::<WorkflowDef>(
        &dir.join("workflows"),
        &format!("{base}/workflows"),
        &mut errs,
    );
    let reports =
        load_dir::<ReportDef>(&dir.join("reports"), &format!("{base}/reports"), &mut errs);
    let notifications = load_dir::<NotificationDef>(
        &dir.join("notifications"),
        &format!("{base}/notifications"),
        &mut errs,
    );
    let jobs = load_dir::<JobDef>(&dir.join("jobs"), &format!("{base}/jobs"), &mut errs);
    let plugins =
        load_dir::<PluginDef>(&dir.join("plugins"), &format!("{base}/plugins"), &mut errs);
    let policies = load_policies(
        &dir.join("policies.yaml"),
        &format!("{base}/policies.yaml"),
        &mut errs,
    );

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
        &base,
        "workflows",
        "workflow",
        &mut errs,
    );
    merge(
        &mut app.reports,
        reports,
        &base,
        "reports",
        "report",
        &mut errs,
    );
    merge(
        &mut app.notifications,
        notifications,
        &base,
        "notifications",
        "notification",
        &mut errs,
    );
    merge(&mut app.jobs, jobs, &base, "jobs", "job", &mut errs);
    merge(
        &mut app.plugins,
        plugins,
        &base,
        "plugins",
        "plugin",
        &mut errs,
    );
    load_modules(&mut app, dir, &base, &mut errs);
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

fn load_dir<T: DeserializeOwned>(
    dir: &Path,
    base: &str,
    errs: &mut Vec<FieldError>,
) -> IndexMap<String, T> {
    let mut out = IndexMap::new();
    for f in yaml_files(dir) {
        let stem = f
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let ext = f.extension().and_then(|s| s.to_str()).unwrap_or("yaml");
        let file = format!("{base}/{stem}.{ext}");
        let src = match std::fs::read_to_string(&f) {
            Ok(s) => s,
            Err(e) => {
                errs.push(FieldError::new(
                    &file,
                    "definition.read_failed",
                    e.to_string(),
                ));
                continue;
            }
        };
        if let Some(v) = parse::<T>(&src, &file, errs) {
            out.insert(stem, v);
        }
    }
    out
}

fn load_policies(file: &Path, shown: &str, errs: &mut Vec<FieldError>) -> Option<Value> {
    let src = match std::fs::read_to_string(file) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            errs.push(FieldError::new(
                shown,
                "definition.read_failed",
                e.to_string(),
            ));
            return None;
        }
    };
    match serde_yaml::from_str::<Value>(&src) {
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
    let raw = strip_location(&inner.to_string());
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
        return FieldError::new(
            format!("{path}/{name}"),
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
