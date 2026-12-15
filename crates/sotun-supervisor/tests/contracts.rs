//! K2a gate: consumer contracts for three sample modules, crash containment, health and the
//! correlation id.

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
    let d = std::env::temp_dir().join(format!("sotun-k2a-{}", uuid::Uuid::new_v4()));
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

/// Consumer-driven contract: what a caller relies on from a capability. Extra fields in the
/// answer are fine (tolerant reader); a missing or retyped field breaks the contract.
struct Contract {
    cap: &'static str,
    input: Value,
    field: &'static str,
    kind: &'static str,
}

fn matches(v: &Value, c: &Contract) -> bool {
    let f = &v[c.field];
    match c.kind {
        "object" => f.is_object(),
        "number" => f.is_number(),
        "string" => f.is_string(),
        _ => false,
    }
}

#[tokio::test]
async fn contracts_hold_for_three_sample_modules() {
    let root = temp();
    let kernel = kernel();
    let loader = Loader::new(kernel.clone(), root.join("state")).unwrap();
    loader
        .load_all(&[counter(&root), hello(&root), echo(&root)])
        .await
        .unwrap();
    let contracts = [
        Contract {
            cap: "echo.say",
            input: json!({"x": 1}),
            field: "echo",
            kind: "object",
        },
        Contract {
            cap: "counter.next",
            input: json!({}),
            field: "n",
            kind: "number",
        },
        Contract {
            cap: "hello.greet",
            input: json!({}),
            field: "hello",
            kind: "string",
        },
    ];
    for c in &contracts {
        let out = run(&kernel, c.cap, c.input.clone()).await.unwrap();
        assert!(matches(&out, c), "contract broken: {} -> {out}", c.cap);
    }
    // Tolerant reader: echo also answers with a `version` the contract never asked for.
    let out = run(&kernel, "echo.say", json!({})).await.unwrap();
    assert!(out.get("version").is_some());
}

#[tokio::test]
async fn a_crashing_module_is_contained_and_reported_not_ready() {
    let root = temp();
    let kernel = kernel();
    let loader = Loader::new(kernel.clone(), root.join("state")).unwrap();
    loader
        .load_all(&[counter(&root), hello(&root), echo(&root)])
        .await
        .unwrap();
    // echo dies on every call; the breaker opens after 5 transport failures, then fails fast.
    let mut last = String::new();
    for _ in 0..8 {
        last = code(run(&kernel, "echo.die", json!({})).await);
    }
    assert_eq!(last, "module.unavailable");
    let health = loader.health().await;
    let by = |n: &str| health.iter().find(|h| h.name == n).unwrap().clone();
    assert!(!by("echo").ready);
    assert!(by("counter").ready && by("hello").ready);
    // The others keep serving.
    assert!(run(&kernel, "counter.next", json!({})).await.is_ok());
    assert!(run(&kernel, "hello.greet", json!({})).await.is_ok());
    // A reload brings fresh code and a closed breaker.
    let echo_mid = by("echo").mid;
    loader.reload(echo_mid).await.unwrap();
    assert!(by_ready(&loader, "echo").await);
    assert!(run(&kernel, "echo.say", json!({})).await.is_ok());
}

async fn by_ready(loader: &Loader, name: &str) -> bool {
    loader
        .health()
        .await
        .iter()
        .any(|h| h.name == name && h.ready)
}

#[tokio::test]
async fn the_request_id_reaches_the_module_as_correlation_id() {
    let root = temp();
    let kernel = kernel();
    let loader = Loader::new(kernel.clone(), root.join("state")).unwrap();
    let dir = module(
        &root,
        "ctxecho",
        "name: ctxecho
version: 1.0.0
abi: 1
tier: process
entry: { command: [python3, main.py] }
capabilities:
  - { id: ctxecho.ctx, kind: query, tier: read }
",
        "main.py",
        "import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if m['method'] == 'module.stop':
        break
    print(json.dumps({'t': 'res', 'id': m['id'], 'ok': True, 'result': {'ctx': m['ctx']}}), flush=True)
",
    );
    loader.load(dir).await.unwrap();
    let out = run(&kernel, "ctxecho.ctx", json!({})).await.unwrap();
    let c = &out["ctx"];
    assert!(c["correlation_id"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(c["correlation_id"], c["request_id"]);
}
