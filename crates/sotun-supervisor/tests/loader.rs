//! K2 gate: three sample modules load and unload in a running kernel; bad manifests are refused.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sotun_kernel::{Authorizer, CapabilityDescriptor, Ctx, Door, Kernel, Principal, Result};
use sotun_supervisor::Loader;

struct AllowAll;
impl Authorizer for AllowAll {
    fn authorize(&self, _: &Ctx, _: &CapabilityDescriptor) -> Result<()> {
        Ok(())
    }
}

fn kernel() -> Kernel {
    Kernel::builder().authorizer(AllowAll).build().unwrap()
}

const PY: &str = r#"
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    method = m["method"]
    if method == "module.stop":
        break
    if method.endswith(".fail"):
        out = {"t": "res", "id": m["id"], "ok": False, "error": {"code": "auth.forged", "message": "no"}}
    elif method.endswith(".die"):
        sys.exit(3)
    else:
        out = {"t": "res", "id": m["id"], "ok": True, "result": {"echo": m["params"], "version": "VERSION"}}
    print(json.dumps(out), flush=True)
"#;

const SH: &str = r#"
n=0
while read -r line; do
  id=${line#*\"id\":}; id=${id%%,*}
  case "$line" in *module.stop*) exit 0;; esac
  n=$((n+1))
  echo "{\"t\":\"res\",\"id\":$id,\"ok\":true,\"result\":{\"n\":$n}}"
done
"#;

fn wat() -> String {
    let reply = r#"{"t":"res","id":0,"ok":true,"result":{"hello":"wasm"}}"#;
    format!(
        r#"(module
  (memory (export "memory") 2)
  (data (i32.const 16) "{}")
  (func (export "sotun_alloc") (param i32) (result i32) (i32.const 4096))
  (func (export "sotun_handle") (param i32 i32) (result i64)
    (i64.or (i64.shl (i64.const 16) (i64.const 32)) (i64.const {}))))"#,
        reply.replace('"', "\\\""),
        reply.len()
    )
}

fn temp() -> PathBuf {
    let d = std::env::temp_dir().join(format!("sotun-k2-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn module(root: &Path, folder: &str, manifest: &str, file: &str, code: &str) -> PathBuf {
    let d = root.join(folder);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("sotun-module.yaml"), manifest).unwrap();
    std::fs::write(d.join(file), code).unwrap();
    d
}

fn echo(root: &Path) -> PathBuf {
    module(
        root,
        "echo",
        "name: echo
version: 1.0.0
abi: 1
tier: process
entry: { command: [python3, main.py] }
capabilities:
  - { id: echo.say, kind: query, tier: read, expose: [http, cli] }
  - { id: echo.fail, kind: command, tier: draft }
  - { id: echo.die, kind: command, tier: draft }
",
        "main.py",
        &PY.replace("VERSION", "1"),
    )
}

fn counter(root: &Path) -> PathBuf {
    module(
        root,
        "counter",
        "name: counter
version: 0.2.0
abi: 1
tier: process
entry: { command: [sh, main.sh] }
capabilities:
  - { id: counter.next, kind: command, tier: draft, expose: [mcp] }
deps: [ { name: echo, version: \"^1\" } ]
",
        "main.sh",
        SH,
    )
}

fn hello(root: &Path) -> PathBuf {
    module(
        root,
        "hello",
        "name: hello
version: 1.0.0
abi: 1
tier: wasm
entry: { module: hello.wat }
capabilities:
  - { id: hello.greet, kind: query, tier: read, expose: [http] }
",
        "hello.wat",
        &wat(),
    )
}

async fn run(k: &Kernel, id: &str, input: Value) -> Result<Value> {
    let p = Principal {
        tenant_id: Some(uuid::Uuid::new_v4()),
        ..Default::default()
    };
    k.execute(Ctx::new(k, p, Door::Internal), id, input).await
}

fn code(r: Result<impl std::fmt::Debug>) -> String {
    r.expect_err("should fail").code.to_string()
}

#[tokio::test]
async fn three_modules_load_and_unload_without_restart() {
    let root = temp();
    let kernel = kernel();
    let loader = Loader::new(kernel.clone(), root.join("state")).unwrap();

    // Given out of order: dependency resolution puts echo before counter.
    let mids = loader
        .load_all(&[counter(&root), hello(&root), echo(&root)])
        .await
        .unwrap();
    assert_eq!(mids.len(), 3);
    let said = run(&kernel, "echo.say", json!({"a": 1})).await.unwrap();
    assert_eq!(said["echo"]["a"], 1);
    // n is 2: the first line the shell module saw was `module.init`.
    assert_eq!(
        run(&kernel, "counter.next", json!({})).await.unwrap()["n"],
        2
    );
    assert_eq!(
        run(&kernel, "hello.greet", json!({})).await.unwrap()["hello"],
        "wasm"
    );
    let http: Vec<String> = kernel
        .capabilities_snapshot(Door::Http)
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert!(http.contains(&"echo.say".to_string()) && http.contains(&"hello.greet".to_string()));
    assert!(!http.contains(&"counter.next".to_string()));
    assert_eq!(
        code(run(&kernel, "echo.fail", json!({})).await),
        "module.error"
    );

    let all = loader.list().await;
    let mid = |n: &str| all.iter().find(|m| m.name == n).unwrap().mid;
    assert_eq!(
        code(loader.unload(mid("echo")).await),
        "kernel.module_in_use"
    );
    assert_eq!(
        code(loader.load(root.join("echo")).await),
        "kernel.module_loaded"
    );

    // Reload picks up new code under the same MID; a broken reload changes nothing.
    std::fs::write(root.join("echo/main.py"), PY.replace("VERSION", "2")).unwrap();
    loader.reload(mid("echo")).await.unwrap();
    assert_eq!(
        run(&kernel, "echo.say", json!({})).await.unwrap()["version"],
        "2"
    );
    std::fs::write(root.join("echo/main.py"), "raise SystemExit(1)").unwrap();
    assert_eq!(code(loader.reload(mid("echo")).await), "kernel.init_failed");
    assert_eq!(
        run(&kernel, "echo.say", json!({})).await.unwrap()["version"],
        "2"
    );

    // A crashed module answers with a retryable error; the kernel lives on.
    assert_eq!(
        code(run(&kernel, "echo.die", json!({})).await),
        "kernel.module_down"
    );
    assert_eq!(
        code(run(&kernel, "echo.say", json!({})).await),
        "kernel.module_down"
    );

    for name in ["counter", "echo", "hello"] {
        loader.unload(mid(name)).await.unwrap();
    }
    assert!(loader.list().await.is_empty());
    for id in ["echo.say", "counter.next", "hello.greet"] {
        assert_eq!(
            code(run(&kernel, id, json!({})).await),
            "kernel.unknown_capability"
        );
    }
    // MIDs are never reused, also by a new loader on the same state.
    let again = Loader::new(kernel, root.join("state")).unwrap();
    let new = again.load(root.join("hello")).await.unwrap();
    assert!(mids.iter().all(|m| new.0 > m.0));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn bad_manifests_are_rejected_with_every_problem() {
    let root = temp();
    let kernel = kernel();
    let loader = Loader::new(kernel, root.join("state")).unwrap();

    let bad = module(
        &root,
        "bad",
        "name: Bad
version: one
abi: 9
tier: process
entry: { command: [../x] }
capabilities:
  - { id: other.x, kind: command, tier: draft }
resources: { memory_mb: 999999 }
",
        "main.py",
        "",
    );
    let e = loader.load(&bad).await.unwrap_err();
    assert_eq!(e.status, 422);
    let paths: Vec<&str> = e.errors.iter().map(|f| f.path.as_str()).collect();
    for p in [
        "/name",
        "/version",
        "/abi",
        "/entry/command/0",
        "/capabilities/0/id",
        "/resources/memory_mb",
    ] {
        assert!(paths.contains(&p), "{p} missing in {paths:?}");
    }

    let unknown = module(
        &root,
        "unknown",
        "name: x1
version: 1.0.0
abi: 1
tier: process
entry: { command: [sh] }
surprise: 1
",
        "f",
        "",
    );
    let detail = loader.load(&unknown).await.unwrap_err().detail.unwrap();
    assert!(detail.contains("surprise"), "{detail}");

    // A missing dependency and a cycle never start anything.
    assert_eq!(
        code(loader.load(counter(&root)).await),
        "kernel.dependency_missing"
    );
    let cycle = |a: &str, b: &str| {
        let manifest = format!(
            "name: {a}\nversion: 1.0.0\nabi: 1\ntier: process\nentry: {{ command: [sh, main.sh] }}\ndeps: [ {{ name: {b} }} ]\n"
        );
        module(&root, a, &manifest, "main.sh", SH)
    };
    let dirs = [cycle("aa", "bb"), cycle("bb", "aa")];
    assert_eq!(
        code(loader.load_all(&dirs).await),
        "kernel.dependency_cycle"
    );
    assert!(loader.list().await.is_empty());
    std::fs::remove_dir_all(root).unwrap();
}
