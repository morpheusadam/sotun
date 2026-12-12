//! F4: which stacks a repository uses and how its environment is built (docs/fusion/RUNNER.md).
//!
//! Reads manifests only; nothing is executed here.

use std::path::Path;

use serde::Serialize;

/// One detected stack of a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stack {
    /// `python`, `node`, `php`, `go` or `docker`.
    pub kind: &'static str,
    /// Manifest files found at the repository root.
    pub manifests: Vec<String>,
    /// Whether the runner can build and run this stack on this machine.
    pub supported: bool,
    /// Tool that builds the environment (`uv`, `pnpm`, ...), empty when none.
    pub tool: &'static str,
    /// Why it is unsupported, or a hint.
    pub note: String,
    /// Entry commands taken from the manifest (`node dist/cli/main.js`).
    pub entries: Vec<String>,
}

fn has(root: &Path, name: &str) -> bool {
    root.join(name).is_file()
}

/// Is `tool` an executable on `PATH`?
pub fn tool_present(tool: &str) -> bool {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .any(|d| d.join(tool).is_file())
        || home_bin(tool)
}

/// `~/.local/bin` is where `uv` and `pnpm` live for user installs.
fn home_bin(tool: &str) -> bool {
    std::env::var_os("HOME").is_some_and(|h| Path::new(&h).join(".local/bin").join(tool).is_file())
}

fn found(root: &Path, names: &[&str]) -> Vec<String> {
    names
        .iter()
        .filter(|n| has(root, n))
        .map(|n| (*n).to_string())
        .collect()
}

/// Detect every stack at the repository root.
pub fn detect(root: &Path) -> Vec<Stack> {
    let mut out = Vec::new();

    let py = found(
        root,
        &[
            "pyproject.toml",
            "requirements.txt",
            "setup.py",
            "setup.cfg",
            "Pipfile",
        ],
    );
    if !py.is_empty() {
        let ok = tool_present("uv");
        out.push(Stack {
            kind: "python",
            manifests: py,
            supported: ok,
            tool: "uv",
            note: if ok {
                String::new()
            } else {
                "uv not found".into()
            },
            entries: Vec::new(),
        });
    }

    if has(root, "package.json") {
        let mut manifests = vec!["package.json".to_string()];
        manifests.extend(found(
            root,
            &[
                "pnpm-lock.yaml",
                "package-lock.json",
                "yarn.lock",
                "bun.lockb",
            ],
        ));
        let ok = tool_present("pnpm") && tool_present("node");
        out.push(Stack {
            kind: "node",
            manifests,
            supported: ok,
            tool: "pnpm",
            note: if ok {
                String::new()
            } else {
                "pnpm or node not found".into()
            },
            entries: node_entries(root),
        });
    }

    if has(root, "composer.json") {
        let ok = tool_present("php");
        out.push(Stack {
            kind: "php",
            manifests: found(root, &["composer.json", "composer.lock"]),
            supported: ok,
            tool: "composer",
            note: if ok {
                String::new()
            } else {
                "unsupported: php is not installed".into()
            },
            entries: Vec::new(),
        });
    }

    if has(root, "go.mod") {
        out.push(Stack {
            kind: "go",
            manifests: found(root, &["go.mod", "go.sum"]),
            supported: false,
            tool: "go",
            note: "unsupported: go runner not built yet".into(),
            entries: Vec::new(),
        });
    }

    let docker = found(
        root,
        &[
            "Dockerfile",
            "docker-compose.yml",
            "docker-compose.yaml",
            "compose.yaml",
        ],
    );
    if !docker.is_empty() {
        out.push(Stack {
            kind: "docker",
            manifests: docker,
            supported: false,
            tool: "",
            note: "recorded only: images are never built or run".into(),
            entries: Vec::new(),
        });
    }
    out
}

/// `bin` entries of package.json as runnable commands.
fn node_entries(root: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(root.join("package.json")) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    match v.get("bin") {
        Some(serde_json::Value::String(p)) => vec![format!("node {p}")],
        Some(serde_json::Value::Object(m)) => m
            .values()
            .filter_map(|p| p.as_str().map(|p| format!("node {p}")))
            .collect(),
        _ => Vec::new(),
    }
}
