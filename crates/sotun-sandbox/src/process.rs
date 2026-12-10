//! A module as a child process: one JSON message per line on stdin/stdout, stderr to the log.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Notify, oneshot, watch};

use sotun_kernel::abi::{MAX_MESSAGE_BYTES, Message, Reply, ReplyError, Request};
use sotun_kernel::manifest::SandboxTier;
use sotun_kernel::module::{ExitStatus, Mid, ModuleInstance, ModuleStats, Signal};
use sotun_kernel::traits::{Sandbox, SpawnSpec};
use sotun_kernel::{Error, Result};

use crate::{down, spawn_failed, unsupported};

#[derive(Debug, Default)]
pub struct ProcessSandbox;

impl Sandbox for ProcessSandbox {
    fn tier(&self) -> SandboxTier {
        SandboxTier::Process
    }

    fn spawn(&self, spec: SpawnSpec) -> BoxFuture<'_, Result<Arc<dyn ModuleInstance>>> {
        async move { Process::start(spec).map(|p| p as Arc<dyn ModuleInstance>) }.boxed()
    }
}

type Waiters = HashMap<u64, oneshot::Sender<Reply>>;
/// `None` once the child stopped talking.
type Pending = Arc<Mutex<Option<Waiters>>>;
type Stdin = Arc<tokio::sync::Mutex<Option<ChildStdin>>>;

struct Process {
    mid: Mid,
    stdin: Stdin,
    pending: Pending,
    next: AtomicU64,
    calls: AtomicU64,
    kill: Arc<Notify>,
    exit: watch::Receiver<Option<ExitStatus>>,
}

impl Process {
    fn start(spec: SpawnSpec) -> Result<Arc<Self>> {
        let argv = &spec.entry.command;
        let program = argv
            .first()
            .ok_or_else(|| spawn_failed("entry.command is empty"))?;
        // A program with a path is relative to the module folder, a bare name comes from PATH.
        let program = if program.contains('/') {
            spec.code_dir.join(program).into_os_string()
        } else {
            program.into()
        };
        let mut child = Command::new(program)
            .args(&argv[1..])
            .current_dir(&spec.code_dir)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("SOTUN_DATA_DIR", &spec.data_dir)
            .env("SOTUN_MODULE", &spec.name)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| spawn_failed(format!("cannot start `{}`: {e}", spec.name)))?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(spawn_failed("no pipes to the child"));
        };
        let stdin: Stdin = Arc::new(tokio::sync::Mutex::new(Some(stdin)));
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let kill = Arc::new(Notify::new());
        let (tx, exit) = watch::channel(None);
        tokio::spawn(log_stderr(spec.name.clone(), stderr));
        tokio::spawn(read_replies(
            spec.name,
            stdout,
            pending.clone(),
            stdin.clone(),
            kill.clone(),
        ));
        tokio::spawn(reap(child, kill.clone(), tx));
        Ok(Arc::new(Self {
            mid: spec.mid,
            stdin,
            pending,
            next: AtomicU64::new(1),
            calls: AtomicU64::new(0),
            kill,
            exit,
        }))
    }

    async fn roundtrip(&self, mut req: Request) -> Result<Reply> {
        let caller_id = req.id;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        req.id = id;
        let (tx, rx) = oneshot::channel();
        match lock(&self.pending).as_mut() {
            Some(map) => map.insert(id, tx),
            None => return Err(down("the module process is gone")),
        };
        let _forget = Forget(&self.pending, id);
        write(&self.stdin, &Message::Req(req)).await?;
        let mut reply = rx
            .await
            .map_err(|_| down("the module stopped before answering"))?;
        reply.id = caller_id;
        Ok(reply)
    }
}

/// Drops the pending entry when a call ends, also when it is cancelled by a timeout.
struct Forget<'a>(&'a Pending, u64);

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        if let Some(map) = lock(self.0).as_mut() {
            map.remove(&self.1);
        }
    }
}

fn lock(p: &Pending) -> MutexGuard<'_, Option<Waiters>> {
    p.lock().unwrap_or_else(|e| e.into_inner())
}

async fn write(stdin: &Stdin, msg: &Message) -> Result<()> {
    let mut line =
        serde_json::to_vec(msg).map_err(|e| Error::new(500, "kernel.abi").detail(e.to_string()))?;
    if line.len() > MAX_MESSAGE_BYTES {
        return Err(Error::new(413, "kernel.message_too_large").detail("over 1 MiB"));
    }
    line.push(b'\n');
    let mut guard = stdin.lock().await;
    let pipe = guard
        .as_mut()
        .ok_or_else(|| down("the module is stopping"))?;
    let sent = async {
        pipe.write_all(&line).await?;
        pipe.flush().await
    };
    sent.await
        .map_err(|e| down(format!("cannot write to the module: {e}")))
}

async fn read_replies(
    name: String,
    stdout: impl AsyncRead + Unpin,
    pending: Pending,
    stdin: Stdin,
    kill: Arc<Notify>,
) {
    let mut out = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        let limit = MAX_MESSAGE_BYTES as u64 + 1;
        match (&mut out).take(limit).read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => break,
            Ok(n) if n > MAX_MESSAGE_BYTES && !line.ends_with(b"\n") => {
                tracing::error!(module = %name, "message over 1 MiB, killing the module");
                kill.notify_one();
                break;
            }
            Ok(_) => {}
        }
        match serde_json::from_slice::<Message>(&line) {
            Ok(Message::Res(r)) => {
                let waiter = lock(&pending).as_mut().and_then(|m| m.remove(&r.id));
                if let Some(tx) = waiter {
                    let _ = tx.send(r);
                }
            }
            // Calls into the kernel need grants (K6): until then every one is denied.
            Ok(Message::Req(r)) => {
                let denied = Message::Res(Reply {
                    id: r.id,
                    ok: false,
                    result: Default::default(),
                    error: Some(ReplyError {
                        code: "kernel.permission_denied".into(),
                        message: "kernel calls are not granted to this module".into(),
                    }),
                });
                if write(&stdin, &denied).await.is_err() {
                    break;
                }
            }
            Ok(Message::Log { level, msg }) => {
                tracing::info!(module = %name, ?level, "{msg}")
            }
            Ok(Message::Ev { topic, .. }) => {
                tracing::debug!(module = %name, ?topic, "event ignored (no event bridge yet)")
            }
            Err(e) => tracing::warn!(module = %name, "not an ABI message: {e}"),
        }
    }
    // Wakes every waiting call with `module_down`.
    *lock(&pending) = None;
}

async fn log_stderr(name: String, stderr: impl AsyncRead + Unpin) {
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(l)) = lines.next_line().await {
        tracing::info!(module = %name, "{l}");
    }
}

async fn reap(mut child: Child, kill: Arc<Notify>, tx: watch::Sender<Option<ExitStatus>>) {
    let status = tokio::select! {
        s = child.wait() => s,
        _ = kill.notified() => {
            let _ = child.start_kill();
            child.wait().await
        }
    };
    let exit = match status {
        Ok(s) => ExitStatus {
            clean: s.success(),
            detail: s.to_string(),
        },
        Err(e) => ExitStatus {
            clean: false,
            detail: e.to_string(),
        },
    };
    let _ = tx.send(Some(exit));
}

impl ModuleInstance for Process {
    fn mid(&self) -> Mid {
        self.mid
    }

    fn call(&self, req: Request, timeout: Duration) -> BoxFuture<'_, Result<Reply>> {
        async move {
            self.calls.fetch_add(1, Ordering::Relaxed);
            tokio::time::timeout(timeout, self.roundtrip(req))
                .await
                .unwrap_or_else(|_| {
                    Err(Error::new(504, "kernel.module_timeout")
                        .detail("the module did not answer in time"))
                })
        }
        .boxed()
    }

    fn signal(&self, s: Signal) -> BoxFuture<'_, Result<()>> {
        async move {
            let notice = |method: &str| {
                Message::Req(Request {
                    id: 0,
                    method: method.into(),
                    ctx: Default::default(),
                    params: Default::default(),
                })
            };
            match s {
                Signal::Kill => self.kill.notify_one(),
                Signal::Term => {
                    // A module that already exited cannot be told; that is fine.
                    let _ = write(&self.stdin, &notice("module.stop")).await;
                    self.stdin.lock().await.take();
                }
                Signal::Hup => write(&self.stdin, &notice("module.reload")).await?,
                Signal::Stop | Signal::Cont => return Err(unsupported(s)),
            }
            Ok(())
        }
        .boxed()
    }

    fn wait(&self) -> BoxFuture<'_, ExitStatus> {
        let mut exit = self.exit.clone();
        async move {
            let seen = exit
                .wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|v| v.clone());
            seen.unwrap_or(ExitStatus {
                clean: false,
                detail: "lost".into(),
            })
        }
        .boxed()
    }

    fn stats(&self) -> ModuleStats {
        ModuleStats {
            calls: self.calls.load(Ordering::Relaxed),
            ..Default::default()
        }
    }
}
