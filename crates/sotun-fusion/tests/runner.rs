//! F4 gate: stack detection and the limited, network-less runner.

use std::path::{Path, PathBuf};

use sotun_fusion::detect::{detect, tool_present};
use sotun_fusion::runner::{Limits, prepare, run, work_dir};

fn temp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fusion-f4-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn put(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_string()).collect()
}

fn can_unshare() -> bool {
    std::process::Command::new("unshare")
        .args(["-rn", "true"])
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn detects_every_stack_and_support() {
    let r = temp("detect");
    put(&r, "pyproject.toml", "[project]\nname='x'\n");
    put(&r, "requirements.txt", "requests\n");
    put(
        &r,
        "package.json",
        r#"{"name":"x","bin":{"x":"dist/cli.js"}}"#,
    );
    put(&r, "package-lock.json", "{}");
    put(&r, "composer.json", "{}");
    put(&r, "go.mod", "module x\n");
    put(&r, "Dockerfile", "FROM scratch\n");
    let stacks = detect(&r);
    let kinds: Vec<_> = stacks.iter().map(|s| s.kind).collect();
    assert_eq!(kinds, ["python", "node", "php", "go", "docker"]);
    let node = &stacks[1];
    assert_eq!(node.manifests, ["package.json", "package-lock.json"]);
    assert_eq!(node.entries, ["node dist/cli.js"]);
    assert_eq!(stacks[0].manifests, ["pyproject.toml", "requirements.txt"]);
    // php is supported only when it is installed; otherwise it says so.
    assert_eq!(stacks[2].supported, tool_present("php"));
    if !stacks[2].supported {
        assert!(stacks[2].note.contains("php is not installed"));
    }
    assert!(!stacks[3].supported && !stacks[4].supported);
    let _ = std::fs::remove_dir_all(r);
}

#[test]
fn empty_repo_has_no_stack() {
    let r = temp("empty");
    put(&r, "README.md", "hi");
    assert!(detect(&r).is_empty());
    let _ = std::fs::remove_dir_all(r);
}

#[test]
fn run_captures_stdout_stderr_and_exit_code() {
    let (repo, sb) = (temp("rr"), temp("rrsb"));
    put(&repo, "a.txt", "x");
    let lim = Limits::default();
    let ok = run(
        &repo,
        &sb,
        &argv(&["sh", "-c", "echo out; echo err >&2"]),
        &lim,
    )
    .unwrap();
    assert_eq!(ok.exit, Some(0));
    assert_eq!(ok.stdout.trim(), "out");
    assert_eq!(ok.stderr.trim(), "err");
    assert!(!ok.timed_out && !ok.net);
    let bad = run(&repo, &sb, &argv(&["sh", "-c", "exit 7"]), &lim).unwrap();
    assert_eq!(bad.exit, Some(7));
    let _ = (std::fs::remove_dir_all(repo), std::fs::remove_dir_all(sb));
}

#[test]
fn timeout_stops_the_command() {
    let (repo, sb) = (temp("to"), temp("tosb"));
    let lim = Limits {
        timeout_secs: 1,
        ..Limits::default()
    };
    let r = run(&repo, &sb, &argv(&["sleep", "30"]), &lim).unwrap();
    assert!(r.timed_out);
    assert!(r.millis < 8000, "took {} ms", r.millis);
    let _ = (std::fs::remove_dir_all(repo), std::fs::remove_dir_all(sb));
}

#[test]
fn output_is_capped() {
    let (repo, sb) = (temp("cap"), temp("capsb"));
    let lim = Limits {
        output_cap: 100,
        ..Limits::default()
    };
    let r = run(
        &repo,
        &sb,
        &argv(&["sh", "-c", "yes | head -c 50000"]),
        &lim,
    )
    .unwrap();
    assert_eq!(r.stdout.len(), 100);
    assert!(r.truncated);
    let _ = (std::fs::remove_dir_all(repo), std::fs::remove_dir_all(sb));
}

#[test]
fn network_is_off_by_default() {
    if !can_unshare() {
        return;
    }
    let (repo, sb) = (temp("net"), temp("netsb"));
    let probe = "import socket;socket.create_connection(('1.1.1.1',443),2)";
    let cmd = argv(&["python3", "-c", probe]);
    let off = run(&repo, &sb, &cmd, &Limits::default()).unwrap();
    assert_ne!(off.exit, Some(0), "no network expected: {}", off.stderr);
    assert!(off.stderr.contains("unreachable") || off.stderr.contains("Errno"));
    // Interfaces other than loopback do not exist inside the sandbox.
    let list = "tail -n +3 /proc/net/dev | cut -d: -f1 | tr -d \" \"";
    let ifs = run(&repo, &sb, &argv(&["sh", "-c", list]), &Limits::default()).unwrap();
    assert_eq!(ifs.stdout.trim(), "lo");
    let _ = (std::fs::remove_dir_all(repo), std::fs::remove_dir_all(sb));
}

#[test]
fn probe_needs_net_and_empty_command_is_rejected() {
    let (repo, sb) = (temp("pr"), temp("prsb"));
    let lim = Limits {
        probe: Some("127.0.0.1:1/".into()),
        ..Limits::default()
    };
    assert!(run(&repo, &sb, &argv(&["true"]), &lim).is_err());
    assert!(run(&repo, &sb, &[], &Limits::default()).is_err());
    let _ = (std::fs::remove_dir_all(repo), std::fs::remove_dir_all(sb));
}

#[test]
fn http_probe_records_the_answer() {
    let (repo, sb) = (temp("hp"), temp("hpsb"));
    put(&repo, "index.html", "hello");
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let lim = Limits {
        net: true,
        timeout_secs: 30,
        probe: Some(format!("127.0.0.1:{port}/index.html")),
        ..Limits::default()
    };
    let cmd = argv(&[
        "python3",
        "-m",
        "http.server",
        &port.to_string(),
        "--bind",
        "127.0.0.1",
    ]);
    let r = run(&repo, &sb, &cmd, &lim).unwrap();
    let http = r.http.expect("http answer");
    assert_eq!(http.status, Some(200));
    assert!(!r.timed_out);
    let _ = (std::fs::remove_dir_all(repo), std::fs::remove_dir_all(sb));
}

#[test]
fn fake_provider_sets_keys_only_when_asked() {
    let (repo, sb) = (temp("fk"), temp("fksb"));
    let cmd = argv(&["sh", "-c", "echo ${OPENAI_API_KEY:-none}"]);
    let off = run(&repo, &sb, &cmd, &Limits::default()).unwrap();
    let lim = Limits {
        fake_provider: true,
        ..Limits::default()
    };
    let on = run(&repo, &sb, &cmd, &lim).unwrap();
    assert_ne!(off.stdout.trim(), "fake-local-key");
    assert_eq!(on.stdout.trim(), "fake-local-key");
    let _ = (std::fs::remove_dir_all(repo), std::fs::remove_dir_all(sb));
}

#[test]
fn prepare_copies_without_touching_the_source() {
    let (repo, sb) = (temp("pp"), temp("ppsb"));
    put(&repo, "main.py", "print(1)");
    put(&repo, ".git/config", "x");
    put(&repo, "node_modules/a/index.js", "x");
    let p = prepare(&repo, &sb).unwrap();
    assert!(p.ok && p.steps.is_empty());
    assert_eq!(p.work, work_dir(&sb, &repo));
    assert!(p.work.join("main.py").is_file());
    assert!(!p.work.join(".git").exists() && !p.work.join("node_modules").exists());
    assert!(repo.join(".git/config").is_file());
    let _ = (std::fs::remove_dir_all(repo), std::fs::remove_dir_all(sb));
}
