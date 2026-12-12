//! Manifests and config examples: `.env.example`, requirements, pyproject, package.json, composer.json.

use regex::Regex;
use serde_json::Value;

use super::is_secret_name;
use crate::map::{CapabilityMap, ConfigKey, Dependency, Source, item_id};

pub fn is_manifest(base: &str) -> bool {
    matches!(base, "package.json" | "composer.json" | "pyproject.toml")
        || (base.starts_with("requirements") && base.ends_with(".txt"))
        || is_env_example(base)
}

fn is_env_example(base: &str) -> bool {
    matches!(
        base,
        ".env.example"
            | ".env.sample"
            | ".env.template"
            | "example.env"
            | "env.example"
            | ".env.dist"
    )
}

fn src_of(rel: &str, line: usize) -> Source {
    Source {
        file: rel.to_string(),
        line: u32::try_from(line).unwrap_or(u32::MAX - 1) + 1,
    }
}

pub fn analyze(rel: &str, base: &str, src: &str, out: &mut CapabilityMap) {
    if is_env_example(base) {
        for (i, l) in src.lines().enumerate() {
            let l = l.trim();
            let Some((k, v)) = l.split_once('=').filter(|_| !l.starts_with('#')) else {
                continue;
            };
            let key = k.trim().trim_start_matches("export ").trim().to_string();
            if key.is_empty() {
                continue;
            }
            let v = v.trim().trim_matches(|c| c == '"' || c == '\'');
            let secret = is_secret_name(&key);
            out.config.push(ConfigKey {
                id: item_id("config", rel, &key),
                source: src_of(rel, i),
                default: (!secret && !v.is_empty()).then(|| v.to_string()),
                secret,
                key,
            });
        }
    } else if base.starts_with("requirements") {
        let re = Regex::new(r"^([A-Za-z0-9_.\-]+)\s*(?:\[[^\]]*\])?\s*(?:[=<>~!]=?\s*([\w.*]+))?")
            .expect("static regex");
        for (i, l) in src.lines().enumerate() {
            let l = l.trim();
            if l.is_empty() || l.starts_with('#') || l.starts_with('-') {
                continue;
            }
            if let Some(c) = re.captures(l) {
                dep(
                    out,
                    rel,
                    i,
                    &c[1],
                    c.get(2).map(|v| v.as_str().to_string()),
                    "pypi",
                );
            }
        }
    } else if base == "pyproject.toml" {
        pyproject(rel, src, out);
    } else if let Ok(v) = serde_json::from_str::<Value>(src) {
        let (sections, eco): (&[&str], &str) = if base == "package.json" {
            (&["dependencies", "devDependencies"], "npm")
        } else {
            (&["require", "require-dev"], "packagist")
        };
        for s in sections {
            if let Some(obj) = v.get(*s).and_then(Value::as_object) {
                for (name, ver) in obj {
                    if name == "php" {
                        continue;
                    }
                    dep(out, rel, 0, name, ver.as_str().map(str::to_string), eco);
                }
            }
        }
    }
}

fn pyproject(rel: &str, src: &str, out: &mut CapabilityMap) {
    let quoted = Regex::new(r#"["']([A-Za-z0-9_.\-]+)\s*(?:\[[^\]]*\])?\s*([<>=~!][^"']*)?["']"#)
        .expect("static regex");
    let mut section = String::new();
    let mut in_list = false;
    for (i, l) in src.lines().enumerate() {
        let t = l.trim();
        if t.starts_with('[') && !in_list {
            section = t.trim_matches(|c| c == '[' || c == ']').to_string();
            continue;
        }
        if section == "project" && t.starts_with("dependencies") && t.contains('[') {
            in_list = !t.contains(']') || t.ends_with('[');
            for c in quoted.captures_iter(t.split_once('=').map_or(t, |p| p.1)) {
                dep(
                    out,
                    rel,
                    i,
                    &c[1],
                    c.get(2).map(|v| v.as_str().trim().to_string()),
                    "pypi",
                );
            }
            continue;
        }
        if in_list {
            for c in quoted.captures_iter(t) {
                dep(
                    out,
                    rel,
                    i,
                    &c[1],
                    c.get(2).map(|v| v.as_str().trim().to_string()),
                    "pypi",
                );
            }
            if t.contains(']') {
                in_list = false;
            }
        } else if section.starts_with("tool.poetry")
            && section.ends_with("dependencies")
            && let Some((name, ver)) = t.split_once('=').filter(|_| !t.starts_with('#'))
        {
            let name = name.trim();
            if name != "python" {
                dep(
                    out,
                    rel,
                    i,
                    name,
                    Some(ver.trim().trim_matches('"').to_string()),
                    "pypi",
                );
            }
        }
    }
}

fn dep(
    out: &mut CapabilityMap,
    rel: &str,
    line: usize,
    name: &str,
    version: Option<String>,
    eco: &str,
) {
    let lower = name.to_ascii_lowercase();
    out.dependencies.push(Dependency {
        id: item_id("dependency", rel, &lower),
        source: src_of(rel, line),
        name: lower.clone(),
        version,
        ecosystem: eco.to_string(),
    });
    let framework = match lower.as_str() {
        "django" => Some("django"),
        "fastapi" => Some("fastapi"),
        "flask" => Some("flask"),
        "sqlalchemy" => Some("sqlalchemy"),
        "pydantic" => Some("pydantic"),
        "express" => Some("express"),
        "commander" => Some("commander"),
        "typeorm" => Some("typeorm"),
        "prisma" | "@prisma/client" => Some("prisma"),
        "laravel/framework" => Some("laravel"),
        "click" => Some("click"),
        "typer" => Some("typer"),
        _ => None,
    };
    if let Some(f) = framework
        && !out.repo.stack.iter().any(|s| s == f)
    {
        out.repo.stack.push(f.to_string());
    }
}
