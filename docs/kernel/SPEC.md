# Sotun kernel: specification (K1)

Sotun stays a web framework. The kernel is the core of the web platform: it runs other code as
**modules** that can be loaded, limited, watched and removed while the server runs. Isolation comes
from the Linux kernel underneath (cgroup v2, namespaces through bubblewrap/podman) and from
wasmtime. We write no operating-system code.

Words used below: a **plugin** is compiled into the server (`trait Plugin`, unchanged). A
**module** is loaded at runtime from a folder with a `sotun-module.yaml`.

## 1. What exists today (K1 study)

| Crate | What it gives the module kernel | What is missing |
|---|---|---|
| `sotun-kernel` | capability registry, `Kernel::execute` (door, tenant, authorizer), event bus, extension points, resources | registry is frozen at `build()`; no unload; a handler panic is not caught |
| `sotun-wasm` | wasmtime with fuel, wall time and memory caps, no ambient imports | hook ABI only (record in, patch out); not a long-lived module |
| `sotun-jobs` | durable queue and cron in PostgreSQL, handler timeouts, stale recovery | no per-owner limit or priority class |
| `sotun-authz` | policy set, `decide(principal, capability, door)` | no module principal, no grants for fs/net/secrets |
| `sotun-files` | `FileStore` trait (local, S3), signed links | no path namespace |
| `sotun-fusion` (docs/fusion) | repo analysis, licence gate, planned "run as external process" | needs a runner: this kernel is that runner |

Ideas taken (design only, no code copied):
- **wasmtime component model**: a module sees only the imports it is given; typed interface with a version in its name. We keep core wasm + JSON for ABI v1 (D-KRN-2).
- **bubblewrap**: start from an empty file system view and add binds; `--unshare-all`, `--die-with-parent`.
- **systemd units**: `Requires`/`After` dependency graph, `Restart=` policies, start limit, watchdog, one cgroup per unit.
- **Erlang/OTP supervisors**: let it crash, restart with a restart-intensity limit; a failure is contained in its own process.

Verified on the Fedora host without root (2026-12-10): bubblewrap 0.12.0 (`--unshare-all` hides
`~/.ssh` and the network), podman 5.8.4, systemd 259 `--user` scopes enforcing `MemoryMax`,
`CPUQuota`, `TasksMax`; cgroup controllers `cpu io memory pids`.

## 2. Crates and layering

```
sotun-kernel      (core, no feature names)  abi, ids, states, signals, manifest types, traits,
                                            dynamic capability table, panic boundary
sotun-sandbox     -> kernel                 tiers (wasm, bwrap, podman), cgroup scopes, quotas
sotun-vfs         -> kernel                 namespace, mounts, watch
sotun-supervisor  -> kernel, sandbox, vfs   loader, init, scheduler, grants, journal, IPC, packages
sotun-cli, sotun-server, sotun-mcp          doors (no new logic)
```

The core defines traits and the module table; it spawns nothing and reads no files. Each new crate
is optional in `sotun-engine`/`sotun-server` (feature `modules`), like `plugins` today (D-PERF-2).

Files: `sotun-kernel/src/{abi,module,manifest,dynamic,traits}.rs`.

## 3. Linux -> Sotun: trait and file per row

| # | Linux | Trait / type | File (under `crates/`) | Phase |
|---|---|---|---|---|
| 1 | syscalls, stable ABI | `AbiVersion`, `Request`, `Reply`, `Errno` | `sotun-kernel/src/abi.rs` | K2 |
| 2 | processes, PIDs, signals | `Mid`, `ModuleState`, `Signal`, `trait ModuleInstance` | `sotun-kernel/src/module.rs` | K2 |
| 3 | scheduler, cgroups | `trait ResourceController`, `trait Scheduler`, `Quota`, `Priority` | `sotun-sandbox/src/cgroup.rs`, `sotun-supervisor/src/sched.rs` | K5 |
| 4 | namespaces, seccomp | `trait Sandbox`, `Tier` (wasm, process, container) | `sotun-sandbox/src/{lib,wasm,bwrap,podman}.rs` | K4 |
| 5 | insmod / rmmod | `ModuleManifest`, `trait Loader` | `sotun-kernel/src/manifest.rs`, `sotun-supervisor/src/loader.rs` | K2 |
| 6 | device drivers | `trait Driver` + `DriverClass` | `sotun-kernel/src/traits.rs` | K2 (classes), later (swaps) |
| 7 | VFS | `trait Mount`, `VPath`, `Node` | `sotun-vfs/src/lib.rs` | K7 |
| 8 | pipes, IPC | `Pipe` (bounded), `Record`, `trait Port` | `sotun-supervisor/src/ipc.rs` | K8 |
| 9 | users, capabilities | `Grants`, `ModulePrincipal`, `trait GrantStore` | `sotun-supervisor/src/grants.rs` | K6 |
| 10 | init / systemd | `Supervisor`, `RestartPolicy`, `HealthCheck` | `sotun-supervisor/src/init.rs` | K3 |
| 11 | journald | `trait Journal`, `LogLine` | `sotun-supervisor/src/journal.rs` | K9 |
| 12 | /proc, ps, top | capabilities `sotun.module.*`, `ModuleStats` | `sotun-supervisor/src/plugin.rs`, `sotun-cli/src/module.rs` | K9 |
| 13 | apt / dnf | `trait PackageSource`, `Lockfile` | `sotun-supervisor/src/pkg.rs` | K10 |
| 14 | panic isolation, kdump | `guard()` (`catch_unwind`), `CrashReport` | `sotun-kernel/src/dynamic.rs`, `sotun-supervisor/src/crash.rs` | K2, K3 |
| 15 | test suites, fuzzing | bad-module fixtures, fuzz targets | `sotun-supervisor/tests/chaos.rs`, `fuzz/` | K11 |

## 4. Core types and traits

```rust
// module.rs
pub struct Mid(pub u64);              // never reused while the host state file lives
pub enum ModuleState { Loading, Running, Stopping, Stopped, Crashed, Failed }
pub enum Signal { Term, Kill, Hup, Stop, Cont }   // Hup = reload config

pub trait ModuleInstance: Send + Sync + 'static {
    fn mid(&self) -> Mid;
    fn call(&self, req: Request) -> BoxFuture<'_, Result<Reply>>;
    fn signal(&self, s: Signal) -> BoxFuture<'_, Result<()>>;
    fn wait(&self) -> BoxFuture<'_, ExitStatus>;   // resolves once, when the instance is gone
    fn stats(&self) -> ModuleStats;                // cpu_ms, rss_bytes, tasks, calls, restarts
}

// traits.rs
pub trait Sandbox: Send + Sync + 'static {
    fn tier(&self) -> Tier;
    fn spawn(&self, spec: SpawnSpec) -> BoxFuture<'_, Result<Arc<dyn ModuleInstance>>>;
}
pub trait ResourceController: Send + Sync {
    fn wrap(&self, mid: Mid, quota: &Quota, cmd: Command) -> Result<Command>;  // systemd scope
    fn usage(&self, mid: Mid) -> Result<Usage>;
    fn freeze(&self, mid: Mid, on: bool) -> Result<()>;                        // Stop / Cont
    fn kill(&self, mid: Mid) -> Result<()>;                                    // whole cgroup
}
pub trait Scheduler: Send + Sync {
    fn admit(&self, mid: Mid, class: Priority) -> BoxFuture<'_, Result<Permit>>;  // drop = release
}
pub enum Priority { Rt, Normal, Batch, Idle }
pub trait Driver: Send + Sync + 'static {
    fn class(&self) -> DriverClass;   // Storage, Database, Llm, Notifier, MarketData, Auth, Runner
    fn name(&self) -> &str;
}
```

Drivers are contributed through the existing extension registry (point `sotun.driver.<class>`,
`ExtensionMode::Exclusive` per name), so `FileStore`, the notifiers and the job runner become
drivers without an API change.

```rust
// loader.rs
pub trait Loader {
    fn load(&self, dir: &Path) -> BoxFuture<'_, Result<Mid>>;    // insmod
    fn unload(&self, mid: Mid) -> BoxFuture<'_, Result<()>>;     // rmmod: refuses while depended on
    fn reload(&self, mid: Mid) -> BoxFuture<'_, Result<()>>;     // new instance, then swap
}
```

### Dynamic capability table

`Kernel` keeps the frozen static map and gains `modules: RwLock<BTreeMap<String, Entry>>`.
`execute` looks in the static map first, then in the table, and runs the **same** `admit` and
`Authorizer` for both. A module name may not equal a static plugin id or `sotun`, so a module can
never shadow a core capability (rule M3). `insert_module(owner, caps)` is all or nothing;
`remove_module(owner)` drops the entries, and calls already running finish against their `Arc`.
`capabilities_snapshot(door) -> Vec<CapabilityDescriptor>` is what HTTP, MCP, CLI and OpenAPI use,
so a loaded module appears on every door without a restart. Every module handler runs inside
`guard()`: a panic becomes error `kernel.module_panic` and a `CrashReport`; the process lives on
(requires `panic = "unwind"`, the default).

## 5. Manifest: `sotun-module.yaml` (schema v1)

```yaml
name: resizer              # ^[a-z][a-z0-9_]{1,31}$ ; also the capability owner prefix
version: 1.2.0             # semver
abi: 1
title: { en: Image resizer, fa: تغییر اندازه تصویر }
tier: process              # wasm | process | container
entry:
  command: [python3, main.py]   # process: argv inside the module folder, no shell
  # module: resizer.wasm        # wasm
  # image: localhost/resizer:1  # container
capabilities:              # what the module provides: <name>.<aggregate>.<verb>
  - { id: resizer.image.resize, kind: command, tier: draft, input: schemas/resize.json,
      expose: [http, cli], idempotent: true }
permissions:               # what the module may use; everything not listed is denied
  fs: [ { path: data, access: rw } ]    # relative = module data dir; absolute needs approval
  net: none                             # none | host | [ "api.example.com:443" ]
  secrets: []                           # names only, never values
  calls: [ sotun.record.list ]          # capability ids or "owner.*"
resources: { memory_mb: 256, cpu_percent: 50, tasks: 64, open_files: 256,
             call_timeout_ms: 30000, jobs: 4, priority: normal }
restart: { policy: on-failure, max: 5, window_s: 60, backoff_ms: 200 }   # always|on-failure|never
health: { interval_s: 10, timeout_ms: 1000, watchdog_s: 0 }
deps: [ { name: storage_s3, version: "^1" } ]
```

Validation (all problems reported at once, as `FieldError` with a JSON pointer): unknown keys are
errors; `name` pattern and not reserved; `abi` supported; capability ids carry the name prefix and
are unique; `entry` matches `tier` and stays inside the module folder (symlinks resolved); limits
inside host maxima; `deps` acyclic and satisfied. A manifest is at most 64 KiB.

`net` as a host list is enforced by the broker: the sandbox itself gets **no** network and the
module reaches those hosts only through `sotun.net.fetch`. Only `net: host` shares the host network
(approval required). bubblewrap cannot filter by host name, so we do not pretend it can.

## 6. ABI v1 (`sotun:module/v1`)

One message shape for every tier, JSON, at most 1 MiB per message:

```json
{"t":"req","id":7,"method":"resizer.image.resize","ctx":{"tenant":"...","request_id":"..."},"params":{}}
{"t":"res","id":7,"ok":true,"result":{}}
{"t":"res","id":7,"ok":false,"error":{"code":"resizer.bad_size","message":"..."}}
{"t":"ev","topic":"resizer.image.resized.v1","payload":{}}
{"t":"log","level":"info","msg":"..."}
```

- Host -> module methods: capability ids, plus `module.init`, `module.health`, `module.reload`, `module.stop`, `pipe.open|data|credit|close`.
- Module -> host methods: `kernel.call {capability,input}`, `kernel.emit`, `pipe.*`.
- **process / container**: one JSON object per line on stdin/stdout; stderr goes to the journal. Any language works, so any repository can be wrapped.
- **wasm**: exports `memory`, `sotun_alloc(len)->ptr`, `sotun_handle(ptr,len)->i64` (`ptr<<32|len`); imports from `sotun_v1`: `call(ptr,len)->i64`, `log(level,ptr,len)`, `emit(ptr,len)`. Nothing else is linked. The existing hook ABI (`docs/plugins.md`) is unchanged.
- Compatibility: fields are only added; unknown fields are ignored; a removed or changed meaning needs ABI 2, and the host keeps 2 majors.

A call into the kernel from a module runs with **caller ∩ grants**: the module can never do more
than its grants, nor more than the user who triggered it. Background calls use the module principal
(`ModulePrincipal { mid, name, tenant, grants }`), pinned to one workspace.

## 7. State machine

```
            load                 init ok
 (absent) ------> Loading ----------------> Running
                    | invalid/init fails       |  TERM / unload
                    v                          v
                  Failed                    Stopping ---> Stopped ---> (absent)
                                               ^  KILL after grace 5 s
 Running --exit/panic/health x3/OOM--> Crashed --restart policy--> Loading
 Crashed --restart limit reached--> Failed
 Running <--STOP/CONT--> Running (frozen flag, calls queue up to their timeout)
 Running --HUP/reload--> new instance Loading; swap when Running; old one drains, then Stops
```

Any other transition is a bug: `ModuleState::can(to) -> bool` in `module.rs` is the single table and
has an exhaustive test. Calls to a module that is not `Running` fail with `kernel.module_down`
(retryable).

## 8. Who may manage modules

Modules are host code, not workspace data. `load`, `unload`, `install`, `approve`, `kill` require
`principal.operator` (CLI), never a workspace admin and never an API token. Read-only
`sotun.module.list|get|logs` are available to the operator; the portal admin page (K9) shows them
only to users listed in the server setting `SOTUN_OPERATORS`.

Install shows the manifest's permissions and records an approval with the manifest hash; a changed
`permissions` block needs a new approval (K6). Every grant decision that denies is journalled.

## 9. Where state lives

`$SOTUN_HOME/modules` (default `~/.local/share/sotun/modules`): `<name>/<version>/` (code, read
only to the module), `<name>/data/` (its only writable place), `modules.lock` (name, version,
source, sha256, approved permissions hash), `journal/<name>.jsonl` (rotated). Files, not
PostgreSQL: the kernel must be able to log and list modules while the database is down.

VFS (K7): `/apps/<app>/<model>/<id>`, `/files/<id>`, `/jobs/<id>/{status,log,out}`,
`/modules/<mid>/{state,stats,config,crash,log}`, `/events/<topic>`. `trait Mount { fn read; fn list;
fn watch }`, each backed by capabilities, so permissions are the same on every door.

## 10. Compatibility shim

Existing apps and compiled plugins need no manifest: they stay in the static map and show up in
`lsmod` as `builtin` modules (MID 0 range, cannot be unloaded). Nothing in the portal changes
until K12.

## 10a. Resilience and observability (K2a)

Every module gets a `Guard` (`sotun-supervisor::resilience`) around each call: bulkhead (32 in
flight), circuit breaker (5 transport failures open it, 10 s cooldown, one probe), retries with
jitter for idempotent capabilities only. A module's own `ok:false` answer never counts as failure.
K3 reads the same breaker for health and restarts. `Loader::health()` gives per-module readiness.
`ctx.correlation_id` (= the door's request id) travels to every module call. Rules for authors:
`docs/engineering/SERVICES.md`. The manifest does not carry guard tunables yet (K5 may add them).

## 10b. Supervisor (K3)

`Loader` supervises every module it loads (code in `sotun-supervisor/src/loader/init.rs`). Exit of an instance: clean + `on-failure`/`never` -> `stopped`; otherwise `crashed`, then restart per `restart:` (backoff doubles, `max` per `window_s`, else `failed`). `module.health` probes run every `health.interval_s` (0 = off); three silent probes or `watchdog_s` of silence kill the instance. API: `Loader::signal(mid, Signal)`, `revive(mid)`, `shutdown()` (dependents first), `list()` shows `restarts` and `last_exit`.

## 11. Phase gates

K2 load/unload 3 modules live, bad manifest rejected. K3 restart policy and start order. K4 no
`~/.ssh`, no net unless granted. K5 memory and CPU limits measured. K6 denied and logged. K7 CLI
and API read the same node. K8 100k records, bounded memory. K9 `ps top kill lsmod modinfo logs
dmesg` + admin page. K10 install, upgrade, rollback. K11 chaos, fuzz, 50 modules, soak. K12 portal
modules on manifests, docs fa + en.

Known limits: Windows runs process modules with Job Objects only (no file system or network
isolation) and says so in `modinfo`; seccomp filters are not written by us; one host only.
