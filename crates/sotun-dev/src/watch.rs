//! File watching: a change under the app folder becomes one "something changed" signal, after a
//! quiet period, so an editor that writes several files or a temp file plus a rename causes one
//! reload. `notify` uses inotify / FSEvents / ReadDirectoryChanges and falls back to polling when
//! the platform watcher cannot start (or when `SOTUN_DEV_POLL=1`, for network folders).

use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::{Config as NotifyConfig, Event, EventKind, PollWatcher, RecursiveMode, Watcher};
use sotun_types::{Error, Result};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// Keeps the OS watcher alive; dropping it stops the watching.
pub struct Guard {
    _watcher: Box<dyn Send>,
    /// True when the polling fallback is in use.
    pub polling: bool,
}

/// Does this path matter for the definitions? YAML files, and folders (created, removed or
/// renamed app folders have no extension).
pub fn relevant(path: &Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some(e) => e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml"),
        None => {
            // `.swp`-like names have an extension; a bare name is a folder or an extensionless
            // file nobody reads. Hidden names (`.git`) are noise.
            !path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with('.'))
        }
    }
}

fn handle(tx: &UnboundedSender<()>, res: notify::Result<Event>) {
    let Ok(ev) = res else {
        // A watcher error (for example an overflowed queue) may have lost events: reload to be safe.
        let _ = tx.send(());
        return;
    };
    if matches!(ev.kind, EventKind::Access(_)) {
        return;
    }
    if ev.paths.is_empty() || ev.paths.iter().any(|p| relevant(p)) {
        let _ = tx.send(());
    }
}

/// Start watching `root` (recursively). Each relevant change sends one `()`.
pub fn watch(root: &Path, force_poll: bool) -> Result<(Guard, UnboundedReceiver<()>)> {
    let (tx, rx) = unbounded_channel();
    let fail = |e: notify::Error| {
        Error::new(500, "dev.watch_failed").detail(format!(
            "cannot watch {}: {e} (set SOTUN_DEV_POLL=1 to watch by polling)",
            root.display()
        ))
    };
    // The poller accepts a missing path without complaint, so say it plainly first.
    if !root.exists() {
        return Err(Error::new(500, "dev.watch_failed").detail(format!(
            "cannot watch {}: it does not exist",
            root.display()
        )));
    }
    if !force_poll {
        let tx2 = tx.clone();
        let made = notify::recommended_watcher(move |res| handle(&tx2, res));
        if let Ok(mut w) = made
            && w.watch(root, RecursiveMode::Recursive).is_ok()
        {
            return Ok((
                Guard {
                    _watcher: Box::new(w),
                    polling: false,
                },
                rx,
            ));
        }
    }
    let tx2 = tx.clone();
    let cfg = NotifyConfig::default().with_poll_interval(Duration::from_millis(500));
    let mut w = PollWatcher::new(move |res| handle(&tx2, res), cfg).map_err(fail)?;
    w.watch(root, RecursiveMode::Recursive).map_err(fail)?;
    Ok((
        Guard {
            _watcher: Box::new(w),
            polling: true,
        },
        rx,
    ))
}

/// Wait for a change, then until `quiet` passes without another one. `None` when the watcher is
/// gone.
pub async fn next_batch(rx: &mut UnboundedReceiver<()>, quiet: Duration) -> Option<()> {
    rx.recv().await?;
    loop {
        match tokio::time::timeout(quiet, rx.recv()).await {
            Ok(Some(())) => continue,
            Ok(None) => return Some(()),
            Err(_) => return Some(()),
        }
    }
}

/// The canonical form of the watched root, for display.
pub fn display(root: &Path) -> PathBuf {
    root.canonicalize().unwrap_or_else(|_| root.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::TempDir;
    use std::time::Instant;

    #[test]
    fn only_yaml_files_and_folders_matter() {
        assert!(relevant(Path::new("apps/crm/app.yaml")));
        assert!(relevant(Path::new("apps/crm/models/Lead.YML")));
        assert!(relevant(Path::new("apps/new_app")));
        assert!(!relevant(Path::new("apps/crm/.app.yaml.swp")));
        assert!(!relevant(Path::new("apps/crm/app.yaml~")));
        assert!(!relevant(Path::new("apps/crm/notes.md")));
        assert!(!relevant(Path::new("apps/.git")));
    }

    #[tokio::test]
    async fn a_burst_of_signals_is_one_batch() {
        let (tx, mut rx) = unbounded_channel();
        for _ in 0..5 {
            tx.send(()).unwrap();
        }
        let t = Instant::now();
        assert_eq!(
            next_batch(&mut rx, Duration::from_millis(60)).await,
            Some(())
        );
        assert!(t.elapsed() >= Duration::from_millis(60));
        // Nothing is left over: the next wait blocks until a new signal.
        let waited = tokio::time::timeout(
            Duration::from_millis(150),
            next_batch(&mut rx, Duration::from_millis(10)),
        )
        .await;
        assert!(waited.is_err(), "no leftover signal");
        tx.send(()).unwrap();
        assert_eq!(
            next_batch(&mut rx, Duration::from_millis(10)).await,
            Some(())
        );
    }

    #[tokio::test]
    async fn closed_watcher_ends_the_wait() {
        let (tx, mut rx) = unbounded_channel::<()>();
        drop(tx);
        assert_eq!(next_batch(&mut rx, Duration::from_millis(10)).await, None);
    }

    async fn saw_change(rx: &mut UnboundedReceiver<()>) -> bool {
        tokio::time::timeout(
            Duration::from_secs(10),
            next_batch(rx, Duration::from_millis(100)),
        )
        .await
        .is_ok_and(|v| v.is_some())
    }

    #[tokio::test]
    async fn saving_a_yaml_file_signals_a_change() {
        let t = TempDir::new("watch");
        std::fs::write(t.path().join("app.yaml"), "app: x\n").unwrap();
        let (_g, mut rx) = watch(t.path(), false).expect("watcher");
        std::fs::write(t.path().join("app.yaml"), "app: y\n").unwrap();
        assert!(saw_change(&mut rx).await, "a save is noticed");
    }

    #[tokio::test]
    async fn a_new_file_in_a_new_subfolder_is_noticed() {
        let t = TempDir::new("watchnew");
        let (_g, mut rx) = watch(t.path(), false).expect("watcher");
        let sub = t.path().join("shop");
        std::fs::create_dir(&sub).unwrap();
        assert!(saw_change(&mut rx).await, "the folder is noticed");
        std::fs::write(sub.join("app.yaml"), "app: shop\n").unwrap();
        assert!(saw_change(&mut rx).await, "the file inside it is noticed");
    }

    #[tokio::test]
    async fn the_polling_fallback_works_too() {
        let t = TempDir::new("watchpoll");
        std::fs::write(t.path().join("app.yaml"), "app: x\n").unwrap();
        let (g, mut rx) = watch(t.path(), true).expect("poll watcher");
        assert!(g.polling);
        // The poller compares modification times: wait out coarse timestamps before the edit.
        tokio::time::sleep(Duration::from_millis(1100)).await;
        std::fs::write(t.path().join("app.yaml"), "app: changed\n").unwrap();
        assert!(saw_change(&mut rx).await, "polling notices the save");
    }

    #[test]
    fn a_missing_folder_is_a_clear_error() {
        let err = watch(Path::new("/definitely/not/here"), true)
            .err()
            .expect("error");
        assert_eq!(err.code, "dev.watch_failed");
    }
}
