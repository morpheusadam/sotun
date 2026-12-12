//! Analyzers (docs/fusion/ANALYZERS.md): read a repository folder and fill a [`CapabilityMap`].
//!
//! Each language is a plugin behind the [`Analyzer`] trait. Files are parsed with tree-sitter (error
//! tolerant, never runs repository code); small text formats (SQL, Prisma, `.env.example`, manifests)
//! are read line by line.

mod js;
mod manifest;
mod php;
mod python;
mod sql;

use std::collections::BTreeMap;
use std::path::Path;

use tree_sitter::Node;

use crate::map::{CapabilityMap, Source};

/// One language (or file format) plugin.
pub trait Analyzer {
    /// Name stored in `repo.languages`.
    fn language(&self) -> &'static str;
    /// File extensions it reads, lower case, without the dot.
    fn extensions(&self) -> &'static [&'static str];
    /// Add everything found in one file. `rel` is the path relative to the repo root with `/`.
    fn analyze(&self, rel: &str, src: &str, out: &mut CapabilityMap);
}

/// Every built-in analyzer.
fn analyzers() -> Vec<Box<dyn Analyzer + Sync>> {
    vec![
        Box::new(python::Python),
        Box::new(js::Js { typescript: false }),
        Box::new(js::Js { typescript: true }),
        Box::new(php::Php),
        Box::new(sql::Sql),
    ]
}

const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "venv",
    ".venv",
    "env",
    "__pycache__",
    "vendor",
    "dist",
    "build",
    "target",
    ".tox",
    "site-packages",
    "tests",
    "test",
    "__tests__",
    ".next",
];
const MAX_FILE: u64 = 400_000;

/// Counts of what was read, for the report and metrics.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stats {
    pub files: usize,
    pub by_language: BTreeMap<String, usize>,
}

/// Analyse the repository at `root` (a folder) and return its capability map.
pub fn analyze_repo(root: &Path, name: &str) -> (CapabilityMap, Stats) {
    let mut map = CapabilityMap::new(name);
    let mut stats = Stats::default();
    let all = analyzers();
    let mut files = Vec::new();
    collect(root, root, &mut files);
    files.sort();

    let threads = std::thread::available_parallelism()
        .map_or(4, std::num::NonZero::get)
        .min(8);
    let parts: Vec<(CapabilityMap, Stats)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                let (files, all) = (&files, &all);
                scope.spawn(move || {
                    let mut m = CapabilityMap::new("part");
                    let mut st = Stats::default();
                    for (rel, path) in files.iter().skip(t).step_by(threads) {
                        analyze_file(all, rel, path, &mut m, &mut st);
                    }
                    (m, st)
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    for (m, st) in parts {
        map.entities.extend(m.entities);
        map.relations.extend(m.relations);
        map.endpoints.extend(m.endpoints);
        map.functions.extend(m.functions);
        map.commands.extend(m.commands);
        map.config.extend(m.config);
        map.screens.extend(m.screens);
        map.dependencies.extend(m.dependencies);
        map.repo.stack.extend(m.repo.stack);
        stats.files += st.files;
        for (k, v) in st.by_language {
            *stats.by_language.entry(k).or_default() += v;
        }
    }

    for lang in stats.by_language.keys() {
        if !map.repo.languages.contains(lang) {
            map.repo.languages.push(lang.clone());
        }
    }
    finish(&mut map);
    (map, stats)
}

fn analyze_file(
    all: &[Box<dyn Analyzer + Sync>],
    rel: &str,
    path: &Path,
    map: &mut CapabilityMap,
    stats: &mut Stats,
) {
    let ext = rel.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let base = rel.rsplit('/').next().unwrap_or(rel);
    if rel.ends_with(".min.js") {
        return;
    }
    if manifest::is_manifest(base) {
        if let Ok(src) = std::fs::read_to_string(path) {
            manifest::analyze(rel, base, &src, map);
        }
        return;
    }
    for a in all {
        if a.extensions().contains(&ext.as_str()) {
            let Ok(src) = std::fs::read_to_string(path) else {
                return;
            };
            a.analyze(rel, &src, map);
            stats.files += 1;
            *stats
                .by_language
                .entry(a.language().to_string())
                .or_default() += 1;
            return;
        }
    }
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, std::path::PathBuf)>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let path = entry.path();
        let fname = entry.file_name().to_string_lossy().into_owned();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if !SKIP_DIRS.contains(&fname.as_str()) {
                collect(root, &path, out);
            }
        } else if ft.is_file()
            && entry.metadata().is_ok_and(|m| m.len() <= MAX_FILE)
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push((rel.to_string_lossy().replace('\\', "/"), path.clone()));
        }
    }
}

/// Sort and de-duplicate every list, drop secret values.
fn finish(map: &mut CapabilityMap) {
    macro_rules! tidy {
        ($v:expr) => {
            $v.sort_by(|a, b| a.id.cmp(&b.id));
            $v.dedup_by(|a, b| a.id == b.id);
        };
    }
    tidy!(map.entities);
    tidy!(map.relations);
    tidy!(map.endpoints);
    tidy!(map.functions);
    tidy!(map.commands);
    tidy!(map.config);
    tidy!(map.screens);
    tidy!(map.dependencies);
    map.repo.languages.sort();
    map.repo.stack.sort();
    map.repo.stack.dedup();
    map.redact();
}

// ---- helpers shared by the plugins -------------------------------------------------------------

pub(crate) fn text<'a>(n: Node, src: &'a str) -> &'a str {
    src.get(n.byte_range()).unwrap_or("")
}

pub(crate) fn line_of(n: Node) -> u32 {
    u32::try_from(n.start_position().row).unwrap_or(u32::MAX - 1) + 1
}

pub(crate) fn source(file: &str, n: Node) -> Source {
    Source {
        file: file.to_string(),
        line: line_of(n),
    }
}

/// Visit `n` and every descendant, parents first.
pub(crate) fn walk<'t>(n: Node<'t>, f: &mut dyn FnMut(Node<'t>)) {
    f(n);
    let mut cur = n.walk();
    for child in n.children(&mut cur) {
        walk(child, f);
    }
}

/// `"abc"`, `'abc'`, `r"abc"`, `` `abc` `` -> `abc`.
pub(crate) fn unquote(s: &str) -> String {
    let t = s.trim();
    let Some(start) = t.find(['"', '\'', '`']) else {
        return t.to_string();
    };
    let q = t.as_bytes()[start] as char;
    let inner = &t[start..];
    let triple = q.to_string().repeat(3);
    let inner = if inner.starts_with(&triple) && inner.len() >= 6 {
        &inner[3..inner.len() - 3]
    } else {
        inner.trim_start_matches(q).trim_end_matches(q)
    };
    inner.to_string()
}

/// Map a source type to one of: string, text, int, decimal, bool, datetime, date, json, uuid, bytes.
pub(crate) fn normalise_type(s: &str) -> Option<String> {
    let l = s.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| l.contains(w));
    let t = if has(&["uuid"]) {
        "uuid"
    } else if has(&["bool", "tinyint(1)"]) {
        "bool"
    } else if has(&["datetime", "timestamp"]) {
        "datetime"
    } else if has(&["date"]) {
        "date"
    } else if has(&["decimal", "numeric", "money", "float", "double", "real"]) {
        "decimal"
    } else if has(&["int", "serial", "increments"]) {
        "int"
    } else if has(&["json", "dict", "jsonb"]) {
        "json"
    } else if has(&["blob", "bytea", "binary", "bytes"]) {
        "bytes"
    } else if has(&["text", "longtext", "mediumtext"]) {
        "text"
    } else if has(&["char", "str", "email", "slug", "url", "varchar", "enum"]) {
        "string"
    } else {
        return None;
    };
    Some(t.to_string())
}

/// `Optional[x]`, `x | None`, `x?` and `Maybe` forms mean "not required".
pub(crate) fn is_optional_type(s: &str) -> bool {
    s.contains("Optional")
        || s.contains("| None")
        || s.contains("None |")
        || s.trim_end().ends_with('?')
}

/// `{id}`, `<int:id>`, `:id`, `{id?}` in a route path -> parameter names.
pub(crate) fn path_params(path: &str) -> Vec<String> {
    let re = regex::Regex::new(r"\{(\w+)\??\}|<(?:\w+:)?(\w+)>|:(\w+)").expect("static regex");
    re.captures_iter(path)
        .filter_map(|c| c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3)))
        .map(|m| m.as_str().to_string())
        .collect()
}

pub(crate) fn is_secret_name(key: &str) -> bool {
    let k = key.to_ascii_uppercase();
    [
        "KEY",
        "SECRET",
        "TOKEN",
        "PASSWORD",
        "PASSWD",
        "PRIVATE",
        "CREDENTIAL",
    ]
    .iter()
    .any(|w| k.contains(w))
}
