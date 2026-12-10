//! Read and validate `sotun-module.yaml`. Every semantic problem is reported at once.

use std::collections::BTreeSet;
use std::path::{Component, Path};

use serde_json::Value;
use sotun_kernel::abi::ABI_VERSION;
use sotun_kernel::manifest::{ModuleManifest, NetGrant, SandboxTier};
use sotun_kernel::{Error, FieldError, Result};

pub const FILE_NAME: &str = "sotun-module.yaml";
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

/// A manifest that passed every check, with the input schema of each capability.
#[derive(Debug, Clone)]
pub struct Checked {
    pub manifest: ModuleManifest,
    pub version: semver::Version,
    pub schemas: Vec<Value>,
}

type Problem = (String, &'static str, String);

fn rejected(problems: Vec<Problem>) -> Error {
    let summary: Vec<String> = problems
        .iter()
        .map(|(p, _, m)| format!("{p} {m}"))
        .collect();
    let mut e = Error::validation(
        problems
            .into_iter()
            .map(|(p, c, m)| FieldError::new(p, c, m))
            .collect(),
    );
    e.detail = Some(format!("invalid {FILE_NAME}: {}", summary.join("; ")));
    e
}

fn invalid(path: &str, code: &'static str, message: impl Into<String>) -> Error {
    rejected(vec![(path.into(), code, message.into())])
}

pub fn read(dir: &Path) -> Result<Checked> {
    let file = dir.join(FILE_NAME);
    let meta = std::fs::metadata(&file).map_err(|e| {
        invalid(
            "",
            "manifest.missing",
            format!("cannot read {}: {e}", file.display()),
        )
    })?;
    if meta.len() > MAX_MANIFEST_BYTES {
        return Err(invalid("", "manifest.too_large", "over 64 KiB"));
    }
    let text = std::fs::read_to_string(&file)
        .map_err(|e| invalid("", "manifest.unreadable", e.to_string()))?;
    let manifest: ModuleManifest = serde_path_to_error::deserialize(
        serde_yaml::Deserializer::from_str(&text),
    )
    .map_err(|e| {
        let path = e
            .path()
            .to_string()
            .replace(['.', '['], "/")
            .replace(']', "");
        invalid(
            &format!("/{path}"),
            "manifest.syntax",
            e.inner().to_string(),
        )
    })?;
    check(manifest, dir)
}

fn word(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn valid_name(n: &str) -> bool {
    (2..=32).contains(&n.len()) && n.starts_with(|c: char| c.is_ascii_lowercase()) && word(n)
}

/// A relative path whose resolved target is a file inside the module folder.
fn inside(dir: &Path, rel: &str) -> bool {
    let p = Path::new(rel);
    if p.components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return false;
    }
    match (dir.canonicalize(), dir.join(p).canonicalize()) {
        (Ok(d), Ok(f)) => f.starts_with(d) && f.is_file(),
        _ => false,
    }
}

fn check(m: ModuleManifest, dir: &Path) -> Result<Checked> {
    let mut problems: Vec<Problem> = vec![];
    let mut err = |path: &str, code: &'static str, msg: String| {
        problems.push((path.to_string(), code, msg));
    };
    if !valid_name(&m.name) {
        err(
            "/name",
            "manifest.name",
            "must match ^[a-z][a-z0-9_]{1,31}$".into(),
        );
    }
    if ["sotun", "module", "kernel"].contains(&m.name.as_str()) {
        err(
            "/name",
            "manifest.reserved_name",
            format!("`{}` is reserved", m.name),
        );
    }
    let version = semver::Version::parse(&m.version);
    if let Err(e) = &version {
        err(
            "/version",
            "manifest.version",
            format!("not a semver version: {e}"),
        );
    }
    if m.abi == 0 || m.abi > ABI_VERSION {
        err(
            "/abi",
            "manifest.abi",
            format!("this host speaks ABI 1..={ABI_VERSION}"),
        );
    }
    match m.tier {
        SandboxTier::Process => match m.entry.command.first() {
            None => err(
                "/entry/command",
                "manifest.entry",
                "required for the process tier".into(),
            ),
            Some(p) if p.contains('/') && !inside(dir, p) => err(
                "/entry/command/0",
                "manifest.entry",
                format!("`{p}` is not a file inside the module folder"),
            ),
            Some(_) => {}
        },
        SandboxTier::Wasm => match &m.entry.module {
            None => err(
                "/entry/module",
                "manifest.entry",
                "required for the wasm tier".into(),
            ),
            Some(f) if !inside(dir, f) => err(
                "/entry/module",
                "manifest.entry",
                format!("`{f}` is not a file inside the module folder"),
            ),
            Some(_) => {}
        },
        SandboxTier::Container => err(
            "/tier",
            "manifest.tier_unavailable",
            "the container tier is not available yet".into(),
        ),
    }

    let prefix = format!("{}.", m.name);
    let mut ids = BTreeSet::new();
    let mut schemas = vec![];
    for (i, c) in m.capabilities.iter().enumerate() {
        let at = format!("/capabilities/{i}");
        if !c
            .id
            .strip_prefix(&prefix)
            .is_some_and(|r| r.split('.').all(word))
        {
            err(
                &format!("{at}/id"),
                "manifest.capability_id",
                format!("must be `{prefix}<verb>`"),
            );
        }
        if !ids.insert(c.id.as_str()) {
            err(
                &format!("{at}/id"),
                "manifest.duplicate_capability",
                format!("`{}` is declared twice", c.id),
            );
        }
        let mut schema = serde_json::json!({ "type": "object" });
        if let Some(f) = &c.input {
            let parsed = inside(dir, f)
                .then(|| std::fs::read(dir.join(f)).ok())
                .flatten()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
            match parsed {
                Some(v) if v.is_object() => schema = v,
                _ => err(
                    &format!("{at}/input"),
                    "manifest.input_schema",
                    format!("`{f}` is not a JSON Schema file inside the module folder"),
                ),
            }
        }
        schemas.push(schema);
    }

    if let NetGrant::Mode(mode) = &m.permissions.net
        && mode != "none"
        && mode != "host"
    {
        err(
            "/permissions/net",
            "manifest.net",
            "expected none, host or a list of host:port".into(),
        );
    }
    for (i, f) in m.permissions.fs.iter().enumerate() {
        if f.access != "ro" && f.access != "rw" {
            err(
                &format!("/permissions/fs/{i}/access"),
                "manifest.access",
                "expected ro or rw".into(),
            );
        }
    }

    let r = &m.resources;
    for (field, value, max) in [
        ("memory_mb", r.memory_mb, 4096),
        ("cpu_percent", u64::from(r.cpu_percent), 400),
        ("tasks", u64::from(r.tasks), 512),
        ("open_files", u64::from(r.open_files), 4096),
        ("call_timeout_ms", r.call_timeout_ms, 600_000),
        ("jobs", u64::from(r.jobs), 64),
    ] {
        if value == 0 || value > max {
            err(
                &format!("/resources/{field}"),
                "manifest.limit",
                format!("must be 1..={max}"),
            );
        }
    }

    let mut deps = BTreeSet::new();
    for (i, d) in m.deps.iter().enumerate() {
        if d.name == m.name {
            err(
                &format!("/deps/{i}/name"),
                "manifest.dependency_cycle",
                "a module cannot depend on itself".into(),
            );
        }
        if !deps.insert(d.name.as_str()) {
            err(
                &format!("/deps/{i}/name"),
                "manifest.dependency",
                format!("`{}` is listed twice", d.name),
            );
        }
        if let Err(e) = semver::VersionReq::parse(&d.version) {
            err(
                &format!("/deps/{i}/version"),
                "manifest.dependency",
                format!("not a semver requirement: {e}"),
            );
        }
    }

    match version {
        Ok(version) if problems.is_empty() => Ok(Checked {
            manifest: m,
            version,
            schemas,
        }),
        _ => Err(rejected(problems)),
    }
}
