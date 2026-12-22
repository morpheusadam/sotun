//! K3 gate: a killed module restarts per its policy, the restart limit marks it failed, a hung
//! module is killed by the health watchdog, and everything stops in reverse dependency order.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use sotun_kernel::module::{Mid, ModuleState, Signal};
use sotun_kernel::{Authorizer, CapabilityDescriptor, Ctx, Door, Kernel, Principal, Result};
use sotun_supervisor::{Loader, ModuleInfo};

struct AllowAll;
impl Authorizer for AllowAll {
    fn authorize(&self, _: &Ctx, _: &CapabilityDescriptor) -> Result<()> {
        Ok(())
    }
}

fn kernel() -> Kernel {
    Kernel::builder().authorizer(AllowAll).build().unwrap()
}

const ECHO: &str = r#"
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if m["method"] == "module.stop":
        break
    print(json.dumps({"t": "res", "id": m["id"], "ok": True, "result": {"hi": m["params"]}}), flush=True)
"#;

/// Answers `module.init`, then dies without reading anything else.
const ONESHOT: &str = r#"
read -r line
id=${line#*\"id\":}; id=${id%%,*}
echo "{\"t\":\"res\",\"id\":$id,\"ok\":true,\"result\":{}}"
exit 1
"#;

/// Healthy for init and calls, but never answers a health probe.
const HANG: &str = r#"
import json, sys, time
for line in sys.stdin:
    m = json.loads(line)
    if m["method"] == "module.stop":
        break
    if m["method"] == "module.health":
        time.sleep(1000)
    print(json.dumps({"t": "res", "id": m["id"], "ok": True, "result": {}}), flush=True)
"#;

fn temp() -> PathBuf {
    let d = std::env::temp_dir().join(format!("sotun-k3-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn module(root: &Path, name: &str, extra: &str, command: &str, file: &str, code: &str) -> PathBuf {
    let d = root.join(name);
    std::fs::create_dir_all(&d).unwrap();
    let manifest = format!(
        "name: {name}\nversion: 1.0.0\nabi: 1\ntier: process\nentry: {{ command: [{command}, {file}] }}\n\
         capabilities:\n  - {{ id: {name}.say, kind: query, tier: read, expose: [http] }}\n{extra}"
    );
    std::fs::write(d.join("sotun-module.yaml"), manifest).unwrap();
    std::fs::write(d.join(file), code).unwrap();
    d
}

async fn info(l: &Loader, mid: Mid) -> ModuleInfo {
    l.list().await.into_iter().find(|m| m.mid == mid).unwrap()
}

async fn until(l: &Loader, mid: Mid, what: &str, ok: impl Fn(&ModuleInfo) -> bool) -> ModuleInfo {
    for _ in 0..300 {
        let i = info(l, mid).await;
        if ok(&i) {
            return i;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timeout waiting for {what}: {:?}", info(l, mid).await);
}

async fn say(k: &Kernel, id: &str) -> Result<Value> {
    let p = Principal {
        tenant_id: Some(uuid::Uuid::new_v4()),
        ..Default::default()
    };
    k.execute(Ctx::new(k, p, Door::Internal), id, json!({"x": 1}))
        .await
}

fn loader(k: &Kernel, root: &Path) -> Arc<Loader> {
    Loader::new(k.clone(), root.join("state")).unwrap()
}

#[tokio::test]
async fn killed_module_restarts_and_serves_again() {
    let (k, root) = (kernel(), temp());
    let l = loader(&k, &root);
    let d = module(
        &root,
        "echo",
        "restart: { policy: on-failure, max: 5, window_s: 60, backoff_ms: 50 }\n",
        "python3",
        "main.py",
        ECHO,
    );
    let mid = l.load(&d).await.unwrap();
    assert!(say(&k, "echo.say").await.is_ok());
    l.signal(mid, Signal::Kill).await.unwrap();
    let i = until(&l, mid, "restart", |i| {
        i.restarts == 1 && i.state == ModuleState::Running
    })
    .await;
    assert!(i.last_exit.is_some());
    assert!(say(&k, "echo.say").await.is_ok(), "serves after restart");
    // a second kill restarts again
    l.signal(mid, Signal::Kill).await.unwrap();
    until(&l, mid, "second restart", |i| i.restarts == 2).await;
}

#[tokio::test]
async fn policy_never_stays_crashed_and_clean_stop_is_stopped() {
    let (k, root) = (kernel(), temp());
    let l = loader(&k, &root);
    let never = module(
        &root,
        "never",
        "restart: { policy: never }\n",
        "python3",
        "main.py",
        ECHO,
    );
    let mid = l.load(&never).await.unwrap();
    l.signal(mid, Signal::Kill).await.unwrap();
    until(&l, mid, "crashed", |i| i.state == ModuleState::Crashed).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(info(&l, mid).await.state, ModuleState::Crashed);
    assert_eq!(info(&l, mid).await.restarts, 0);

    // on-failure: a clean exit (TERM) is not restarted
    let ok = module(&root, "calm", "", "python3", "main.py", ECHO);
    let m2 = l.load(&ok).await.unwrap();
    l.signal(m2, Signal::Term).await.unwrap();
    until(&l, m2, "stopped", |i| i.state == ModuleState::Stopped).await;
    // revive brings it back
    l.revive(m2).await.unwrap();
    until(&l, m2, "revived", |i| {
        i.state == ModuleState::Running && i.restarts == 1
    })
    .await;
    assert!(say(&k, "calm.say").await.is_ok());
}

#[tokio::test]
async fn restart_limit_marks_failed() {
    let (k, root) = (kernel(), temp());
    let l = loader(&k, &root);
    let d = module(
        &root,
        "flaky",
        "restart: { policy: always, max: 3, window_s: 60, backoff_ms: 20 }\n",
        "sh",
        "main.sh",
        ONESHOT,
    );
    let mid = l.load(&d).await.unwrap();
    let i = until(&l, mid, "failed", |i| i.state == ModuleState::Failed).await;
    assert!(i.restarts <= 3, "{i:?}");
    // revive resets the budget; it fails again but the kernel never went down
    l.revive(mid).await.unwrap();
    until(&l, mid, "failed again", |i| i.state == ModuleState::Failed).await;
    l.unload(mid).await.unwrap();
    assert!(l.list().await.is_empty());
}

#[tokio::test]
async fn hung_module_is_killed_by_the_watchdog() {
    let (k, root) = (kernel(), temp());
    let l = loader(&k, &root);
    let d = module(
        &root,
        "hang",
        "restart: { policy: on-failure, max: 5, window_s: 60, backoff_ms: 50 }\n\
         health: { interval_s: 1, timeout_ms: 200, watchdog_s: 1 }\n",
        "python3",
        "main.py",
        HANG,
    );
    let mid = l.load(&d).await.unwrap();
    until(&l, mid, "watchdog restart", |i| i.restarts >= 1).await;
}

#[tokio::test]
async fn shutdown_goes_in_reverse_dependency_order_and_restart_waits_for_deps() {
    let (k, root) = (kernel(), temp());
    let l = loader(&k, &root);
    let base = module(
        &root,
        "base",
        "restart: { policy: never }\n",
        "python3",
        "main.py",
        ECHO,
    );
    let top = module(
        &root,
        "top",
        "restart: { policy: on-failure, max: 5, window_s: 60, backoff_ms: 50 }\n\
         deps: [ { name: base } ]\n",
        "python3",
        "main.py",
        ECHO,
    );
    // listed in the wrong order on purpose: base must still start first
    let mids = l.load_all(&[top, base]).await.unwrap();
    assert_eq!(mids.len(), 2);
    let (m_base, m_top) = (mids[0], mids[1]);
    // base dies for good; top crashes and cannot restart until base is back
    l.signal(m_base, Signal::Kill).await.unwrap();
    l.signal(m_top, Signal::Kill).await.unwrap();
    until(&l, m_base, "base crashed", |i| {
        i.state == ModuleState::Crashed
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_ne!(info(&l, m_top).await.state, ModuleState::Running);
    l.revive(m_base).await.unwrap();
    until(&l, m_base, "base back", |i| i.state == ModuleState::Running).await;
    until(&l, m_top, "top back", |i| i.state == ModuleState::Running).await;
    l.shutdown().await.unwrap();
    assert!(l.list().await.is_empty());
}
