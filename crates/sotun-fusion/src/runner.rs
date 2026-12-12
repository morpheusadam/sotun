//! F4: build a repository's environment in a sandbox folder and run commands there with limits
//! (docs/fusion/RUNNER.md).
//!
//! The repository is copied first, so the sample itself is never modified. Installs run with
//! network; every `run` has no network unless asked (`Limits::net`).

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;
use sha2::{Digest, Sha256};
use sotun_types::{Error, Result};

use crate::detect::{Stack, detect, tool_present};

/// Limits of one `run`.
#[derive(Debug, Clone)]
pub struct Limits {
    pub timeout_secs: u64,
    /// Data-segment limit in MiB (`prlimit --data`); 0 = none.
    pub memory_mb: u64,
    /// Keep the host network (proxy 10808 and the like). Default: off.
    pub net: bool,
    /// Max bytes kept per stream.
    pub output_cap: usize,
    /// Set fake provider keys so LLM repos start without a paid service.
    pub fake_provider: bool,
    /// `host:port/path`: after start, poll this URL and record the HTTP answer (needs `net`).
    pub probe: Option<String>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout_secs: 120,
            memory_mb: 4096,
            net: false,
            output_cap: 64 * 1024,
            fake_provider: false,
            probe: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Step {
    pub cmd: String,
    /// A failure of an optional step (test/dev extras) does not fail the prepare.
    pub optional: bool,
    pub exit: Option<i32>,
    pub millis: u64,
    pub tail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Prepared {
    pub work: PathBuf,
    pub stacks: Vec<Stack>,
    pub steps: Vec<Step>,
    pub ok: bool,
    pub millis: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct HttpAnswer {
    pub url: String,
    pub status: Option<u16>,
    pub head: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunReport {
    pub cmd: Vec<String>,
    pub exit: Option<i32>,
    pub timed_out: bool,
    pub net: bool,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub millis: u64,
    pub http: Option<HttpAnswer>,
}

/// Default sandbox root next to the database: `<db dir>/sandbox`.
pub fn sandbox_root(db: &Path) -> PathBuf {
    db.parent()
        .unwrap_or_else(|| Path::new("."))
        .join("sandbox")
}

/// Stable working folder of a repository: `<sandbox>/<name>-<hash of path>/repo`.
pub fn work_dir(sandbox: &Path, repo: &Path) -> PathBuf {
    let name = repo
        .file_name()
        .map_or_else(|| "repo".into(), |n| n.to_string_lossy().into_owned());
    let h = Sha256::digest(repo.to_string_lossy().as_bytes());
    let short: String = h.iter().take(4).map(|b| format!("{b:02x}")).collect();
    sandbox.join(format!("{name}-{short}")).join("repo")
}

const SKIP: &[&str] = &[
    ".git",
    "node_modules",
    ".venv",
    "target",
    "__pycache__",
    "dist",
];

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let name = e.file_name();
        let ty = e.file_type()?;
        if ty.is_symlink() {
            continue;
        }
        if ty.is_dir() {
            if SKIP.iter().any(|s| name == *s) {
                continue;
            }
            copy_tree(&e.path(), &to.join(&name))?;
        } else {
            std::fs::copy(e.path(), to.join(&name))?;
        }
    }
    Ok(())
}

fn tail_of(text: &str, max: usize) -> String {
    let t = text.trim_end();
    if t.len() <= max {
        return t.to_string();
    }
    let mut start = t.len() - max;
    while !t.is_char_boundary(start) {
        start += 1;
    }
    t[start..].to_string()
}

/// Environment for commands inside the work folder: venv and node bins first on `PATH`.
fn env_for(work: &Path, fake: bool) -> Vec<(String, String)> {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut path = vec![
        work.join(".venv/bin").to_string_lossy().into_owned(),
        work.join("node_modules/.bin")
            .to_string_lossy()
            .into_owned(),
        format!("{home}/.local/bin"),
    ];
    path.push(std::env::var("PATH").unwrap_or_default());
    let mut env = vec![
        ("PATH".to_string(), path.join(":")),
        (
            "HOME".to_string(),
            work.parent()
                .unwrap_or(work)
                .join("home")
                .to_string_lossy()
                .into_owned(),
        ),
        (
            "VIRTUAL_ENV".to_string(),
            work.join(".venv").to_string_lossy().into_owned(),
        ),
        ("CI".to_string(), "1".to_string()),
    ];
    if fake {
        for k in [
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "GOOGLE_API_KEY",
            "GEMINI_API_KEY",
            "XAI_API_KEY",
            "OPENROUTER_API_KEY",
            "ALPHA_VANTAGE_API_KEY",
            "FINNHUB_API_KEY",
        ] {
            env.push((k.to_string(), "fake-local-key".to_string()));
        }
    }
    env
}

struct Raw {
    exit: Option<i32>,
    timed_out: bool,
    stdout: String,
    stderr: String,
    truncated: bool,
    millis: u64,
    http: Option<HttpAnswer>,
}

fn drain(
    mut r: impl Read + Send + 'static,
    cap: usize,
) -> std::thread::JoinHandle<(Vec<u8>, bool)> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut cut = false;
        let mut buf = [0u8; 8192];
        while let Ok(n) = r.read(&mut buf) {
            if n == 0 {
                break;
            }
            let room = cap.saturating_sub(kept.len());
            if n > room {
                cut = true;
            }
            kept.extend_from_slice(&buf[..n.min(room)]);
        }
        (kept, cut)
    })
}

fn http_probe(target: &str) -> Option<HttpAnswer> {
    let (hostport, path) = target.split_once('/').map_or((target, ""), |(h, p)| (h, p));
    let addr = hostport.to_socket_addrs().ok()?.next()?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(500)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    write!(
        s,
        "GET /{path} HTTP/1.0\r\nHost: {hostport}\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut buf = vec![0u8; 2048];
    let n = s.read(&mut buf).unwrap_or(0);
    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok());
    Some(HttpAnswer {
        url: format!("http://{target}"),
        status,
        head: text.lines().take(8).collect::<Vec<_>>().join("\n"),
    })
}

/// Run `argv` in `cwd` under `timeout`, `prlimit` and (unless `net`) an empty network namespace.
fn exec(cwd: &Path, argv: &[String], env: &[(String, String)], lim: &Limits) -> Result<Raw> {
    let mut full: Vec<String> = vec!["prlimit".into()];
    if lim.memory_mb > 0 {
        full.push(format!("--data={}", lim.memory_mb * 1024 * 1024));
    }
    full.push(format!(
        "--cpu={}",
        lim.timeout_secs.saturating_mul(2).max(10)
    ));
    full.push("--".into());
    if !lim.net {
        full.extend(["unshare".into(), "-rn".into(), "--".into()]);
    }
    full.extend([
        "timeout".into(),
        "-k".into(),
        "3".into(),
        lim.timeout_secs.to_string(),
    ]);
    full.extend(argv.iter().cloned());

    let started = Instant::now();
    let mut child = Command::new(&full[0])
        .args(&full[1..])
        .current_dir(cwd)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::internal().detail(e.to_string()))?;
    let out = drain(child.stdout.take().expect("piped"), lim.output_cap);
    let err = drain(child.stderr.take().expect("piped"), lim.output_cap);

    let mut http = None;
    let mut stopped_by_probe = false;
    let hard = Duration::from_secs(lim.timeout_secs + 10);
    let status = loop {
        if let Some(st) = child
            .try_wait()
            .map_err(|e| Error::internal().detail(e.to_string()))?
        {
            break st.code();
        }
        if started.elapsed() > hard {
            let _ = child.kill();
            break None;
        }
        let answer = match (&lim.probe, lim.net, &http) {
            (Some(url), true, None) => http_probe(url).filter(|a| a.status.is_some()),
            _ => None,
        };
        if answer.is_some() {
            http = answer;
            stopped_by_probe = true;
            let _ = Command::new("kill").arg(child.id().to_string()).status();
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let (so, c1) = out.join().unwrap_or_default();
    let (se, c2) = err.join().unwrap_or_default();
    // timeout(1) exits 124 when it stopped the command; 137 after SIGKILL.
    let timed_out = !stopped_by_probe && matches!(status, Some(124 | 137) | None);
    Ok(Raw {
        exit: status,
        timed_out,
        stdout: String::from_utf8_lossy(&so).into_owned(),
        stderr: String::from_utf8_lossy(&se).into_owned(),
        truncated: c1 || c2,
        millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        http,
    })
}

fn sh(work: &Path, line: &str, env: &[(String, String)], secs: u64) -> Result<Step> {
    let lim = Limits {
        timeout_secs: secs,
        memory_mb: 0,
        net: true,
        output_cap: 32 * 1024,
        ..Limits::default()
    };
    let r = exec(work, &["sh".into(), "-c".into(), line.into()], env, &lim)?;
    Ok(Step {
        cmd: line.to_string(),
        optional: false,
        exit: r.exit,
        millis: r.millis,
        tail: tail_of(&format!("{}\n{}", r.stdout, r.stderr), 600),
    })
}

/// Copy the repository into the sandbox and build the environment of every supported stack.
pub fn prepare(repo: &Path, sandbox: &Path) -> Result<Prepared> {
    let started = Instant::now();
    let stacks = detect(repo);
    let work = work_dir(sandbox, repo);
    if work.exists() {
        std::fs::remove_dir_all(&work).map_err(|e| Error::internal().detail(e.to_string()))?;
    }
    copy_tree(repo, &work).map_err(|e| Error::internal().detail(e.to_string()))?;
    let _ = std::fs::create_dir_all(work.parent().unwrap_or(&work).join("home"));
    let env = env_for(&work, false);

    let mut steps = Vec::new();
    for s in stacks.iter().filter(|s| s.supported) {
        match s.kind {
            "python" => {
                steps.push(sh(&work, "uv venv .venv", &env, 120)?);
                if work.join("requirements.txt").is_file() {
                    steps.push(sh(&work, "uv pip install -r requirements.txt", &env, 900)?);
                }
                // Test/dev extras: one package at a time, so one native build failure
                // (mysqlclient without headers) does not lose pytest.
                for req in [
                    "requirements_test.txt",
                    "requirements-dev.txt",
                    "dev-requirements.txt",
                ] {
                    let Ok(text) = std::fs::read_to_string(work.join(req)) else {
                        continue;
                    };
                    for line in text.lines().map(str::trim) {
                        let plain = !line.is_empty()
                            && line.chars().next().is_some_and(char::is_alphanumeric)
                            && line
                                .chars()
                                .all(|c| c.is_alphanumeric() || "-_.=<>!~[],".contains(c));
                        if plain {
                            let mut st =
                                sh(&work, &format!("uv pip install \"{line}\""), &env, 300)?;
                            st.optional = true;
                            steps.push(st);
                        }
                    }
                }
                if work.join("pyproject.toml").is_file() || work.join("setup.py").is_file() {
                    steps.push(sh(&work, "uv pip install -e .", &env, 900)?);
                }
            }
            "node" => {
                steps.push(sh(&work, "pnpm install --ignore-scripts", &env, 900)?);
                let has_build = std::fs::read_to_string(work.join("package.json"))
                    .is_ok_and(|t| t.contains("\"build\""));
                if has_build {
                    steps.push(sh(&work, "pnpm run build", &env, 600)?);
                }
            }
            _ => {}
        }
    }
    let ok = steps.iter().all(|s| s.optional || s.exit == Some(0));
    Ok(Prepared {
        work,
        stacks,
        steps,
        ok,
        millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

/// Run `argv` inside the repository's sandbox work folder (prepared on first use).
pub fn run(repo: &Path, sandbox: &Path, argv: &[String], lim: &Limits) -> Result<RunReport> {
    if argv.is_empty() {
        return Err(Error::bad_request("fusion.no_command").detail("give a command after --"));
    }
    if lim.probe.is_some() && !lim.net {
        return Err(Error::bad_request("fusion.probe_needs_net")
            .detail("--probe needs --net (the sandbox has no loopback)"));
    }
    if !lim.net && !tool_present("unshare") {
        return Err(Error::bad_request("fusion.no_unshare"));
    }
    let work = work_dir(sandbox, repo);
    if !work.is_dir() {
        prepare(repo, sandbox)?;
    }
    let env = env_for(&work, lim.fake_provider);
    let r = exec(&work, argv, &env, lim)?;
    Ok(RunReport {
        cmd: argv.to_vec(),
        exit: r.exit,
        timed_out: r.timed_out,
        net: lim.net,
        stdout: r.stdout,
        stderr: r.stderr,
        truncated: r.truncated,
        millis: r.millis,
        http: r.http,
    })
}
