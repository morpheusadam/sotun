//! The reload path: load the files, validate, diff against what is live, apply, report.
//!
//! The database and the HTTP server are behind the [`Applier`] trait, so this logic (the part
//! that decides what happens when a file is saved) is unit-tested with a fake applier and temp
//! folders. A failed reload never touches what is live: the old definitions keep serving.

use std::future::Future;
use std::path::PathBuf;

use sotun_model::AppDef;
use sotun_types::{Error, Result};

use crate::diff;
use crate::hub::DevEvent;
use crate::load::{self, Loaded};

/// Puts loaded definitions live (builds the kernel, migrates the dev workspace, swaps the router).
/// Must leave the previous definitions live when it returns an error. On success it returns
/// warnings to show (for example skipped destructive migration steps).
pub trait Applier: Send {
    fn apply(&mut self, loaded: &Loaded) -> impl Future<Output = Result<Vec<String>>> + Send;
}

pub struct Reloader<A: Applier> {
    root: PathBuf,
    applier: A,
    current: Vec<AppDef>,
    /// Fingerprint of the definitions that are live.
    applied_fp: Option<u64>,
    /// Fingerprint of the files at the last attempt.
    last_fp: Option<u64>,
    last_failed: bool,
    seq: u64,
}

impl<A: Applier> Reloader<A> {
    pub fn new(root: PathBuf, applier: A) -> Self {
        Self {
            root,
            applier,
            current: vec![],
            applied_fp: None,
            last_fp: None,
            last_failed: false,
            seq: 0,
        }
    }

    pub fn applier(&self) -> &A {
        &self.applier
    }

    /// The definitions that are live (empty before the first successful reload).
    pub fn current(&self) -> &[AppDef] {
        &self.current
    }

    fn fail(&mut self, error: Error) -> DevEvent {
        self.last_failed = true;
        DevEvent::Failed {
            seq: self.seq,
            error,
        }
    }

    /// Re-read the files and apply them if they changed. The first call applies everything.
    pub async fn reload(&mut self) -> DevEvent {
        let dirs = match load::resolve_dirs(&self.root) {
            Ok(d) => d,
            Err(e) => {
                self.seq += 1;
                return self.fail(e);
            }
        };
        let fp = load::fingerprint(&dirs);
        if self.last_fp == Some(fp) && !self.last_failed {
            return DevEvent::Unchanged { seq: self.seq };
        }
        self.seq += 1;
        self.last_fp = Some(fp);
        let loaded = match load::load(&self.root) {
            Ok(l) => l,
            Err(e) => return self.fail(e),
        };
        if self.applied_fp == Some(loaded.fingerprint) {
            // An error was fixed by putting the files back to what is live.
            self.last_failed = false;
            return DevEvent::Unchanged { seq: self.seq };
        }
        match self.applier.apply(&loaded).await {
            Err(e) => self.fail(e),
            Ok(warnings) => {
                let changes = diff::diff(&self.current, &loaded.apps);
                self.current = loaded.apps;
                self.applied_fp = Some(loaded.fingerprint);
                self.last_failed = false;
                DevEvent::Reloaded {
                    seq: self.seq,
                    changes,
                    warnings,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{Change, Kind};
    use crate::load::{TempDir, write_app};

    /// Records what was applied; can be told to fail.
    #[derive(Default)]
    struct Fake {
        applied: Vec<Vec<String>>,
        fail_with: Option<Error>,
        warn: Vec<String>,
    }

    impl Applier for Fake {
        async fn apply(&mut self, loaded: &Loaded) -> Result<Vec<String>> {
            if let Some(e) = self.fail_with.take() {
                return Err(e);
            }
            self.applied
                .push(loaded.apps.iter().map(|a| a.app.clone()).collect());
            Ok(self.warn.clone())
        }
    }

    fn change(app: &str, section: &str, key: &str, kind: Kind) -> Change {
        Change {
            app: app.into(),
            section: section.into(),
            key: key.into(),
            kind,
        }
    }

    #[tokio::test]
    async fn first_reload_applies_everything() {
        let t = TempDir::new("first");
        write_app(&t, "crm", "{ type: string }");
        let mut r = Reloader::new(t.path().to_path_buf(), Fake::default());
        let ev = r.reload().await;
        assert_eq!(
            ev,
            DevEvent::Reloaded {
                seq: 1,
                changes: vec![change("crm", "app", "", Kind::Added)],
                warnings: vec![]
            }
        );
        assert_eq!(r.applier().applied, vec![vec!["crm".to_string()]]);
        assert_eq!(r.current().len(), 1);
    }

    #[tokio::test]
    async fn saving_without_changes_applies_nothing() {
        let t = TempDir::new("same");
        write_app(&t, "crm", "{ type: string }");
        let mut r = Reloader::new(t.path().to_path_buf(), Fake::default());
        r.reload().await;
        write_app(&t, "crm", "{ type: string }"); // same bytes
        assert_eq!(r.reload().await, DevEvent::Unchanged { seq: 1 });
        assert_eq!(r.applier().applied.len(), 1);
    }

    #[tokio::test]
    async fn an_edit_is_diffed_and_applied() {
        let t = TempDir::new("edit");
        write_app(&t, "crm", "{ type: string }");
        let mut r = Reloader::new(t.path().to_path_buf(), Fake::default());
        r.reload().await;
        write_app(&t, "crm", "{ type: string, required: true }");
        let ev = r.reload().await;
        assert_eq!(
            ev,
            DevEvent::Reloaded {
                seq: 2,
                changes: vec![change("crm", "models", "item", Kind::Changed)],
                warnings: vec![]
            }
        );
        assert_eq!(r.applier().applied.len(), 2);
    }

    #[tokio::test]
    async fn invalid_files_report_errors_and_keep_the_old_definitions() {
        let t = TempDir::new("invalid");
        write_app(&t, "crm", "{ type: string }");
        let mut r = Reloader::new(t.path().to_path_buf(), Fake::default());
        r.reload().await;
        write_app(&t, "crm", "{ type: no_such_type }");
        let ev = r.reload().await;
        let DevEvent::Failed { seq, error } = ev else {
            panic!("expected a failure, got {ev:?}");
        };
        assert_eq!(seq, 2);
        assert!(!error.errors.is_empty(), "paths and hints are reported");
        assert_eq!(r.applier().applied.len(), 1, "nothing was applied");
        assert_eq!(r.current().len(), 1, "old definitions still live");
    }

    #[tokio::test]
    async fn the_same_broken_files_keep_failing_until_fixed() {
        let t = TempDir::new("stillbroken");
        write_app(&t, "crm", "{ type: string }");
        let mut r = Reloader::new(t.path().to_path_buf(), Fake::default());
        r.reload().await;
        write_app(&t, "crm", "{ type: no_such_type }");
        assert!(matches!(r.reload().await, DevEvent::Failed { seq: 2, .. }));
        assert!(matches!(r.reload().await, DevEvent::Failed { seq: 3, .. }));
        // Fix it by going back to what is live: nothing to apply, but the error clears.
        write_app(&t, "crm", "{ type: string }");
        assert_eq!(r.reload().await, DevEvent::Unchanged { seq: 4 });
        assert_eq!(r.reload().await, DevEvent::Unchanged { seq: 4 });
        assert_eq!(r.applier().applied.len(), 1);
    }

    #[tokio::test]
    async fn fixing_forward_applies_the_new_definitions() {
        let t = TempDir::new("fixforward");
        write_app(&t, "crm", "{ type: string }");
        let mut r = Reloader::new(t.path().to_path_buf(), Fake::default());
        r.reload().await;
        write_app(&t, "crm", "{ type: no_such_type }");
        r.reload().await;
        write_app(&t, "crm", "{ type: string, max: 50 }");
        assert!(matches!(
            r.reload().await,
            DevEvent::Reloaded { seq: 3, .. }
        ));
        assert_eq!(r.applier().applied.len(), 2);
    }

    #[tokio::test]
    async fn an_apply_error_keeps_the_old_definitions_and_is_retried_on_next_save() {
        let t = TempDir::new("applyerr");
        write_app(&t, "crm", "{ type: string }");
        let mut r = Reloader::new(t.path().to_path_buf(), Fake::default());
        r.reload().await;
        write_app(&t, "crm", "{ type: string, required: true }");
        r.applier.fail_with = Some(Error::new(500, "store.migrate_failed").detail("boom"));
        let ev = r.reload().await;
        assert!(
            matches!(&ev, DevEvent::Failed { error, .. } if error.code == "store.migrate_failed"),
            "{ev:?}"
        );
        assert_eq!(r.current().len(), 1);
        // Saving again (same bytes) retries, because the last attempt failed.
        let ev = r.reload().await;
        assert!(matches!(ev, DevEvent::Reloaded { seq: 3, .. }), "{ev:?}");
    }

    #[tokio::test]
    async fn warnings_of_the_applier_are_reported() {
        let t = TempDir::new("warn");
        write_app(&t, "crm", "{ type: string }");
        let mut r = Reloader::new(
            t.path().to_path_buf(),
            Fake {
                warn: vec!["column dropped later".into()],
                ..Fake::default()
            },
        );
        let ev = r.reload().await;
        assert!(
            matches!(&ev, DevEvent::Reloaded { warnings, .. } if warnings == &["column dropped later"]),
            "{ev:?}"
        );
    }

    #[tokio::test]
    async fn a_new_app_folder_appears_and_a_missing_root_fails_cleanly() {
        let t = TempDir::new("newapp");
        write_app(&t, "crm", "{ type: string }");
        let mut r = Reloader::new(t.path().to_path_buf(), Fake::default());
        r.reload().await;
        write_app(&t, "shop", "{ type: string }");
        let ev = r.reload().await;
        let DevEvent::Reloaded { changes, .. } = ev else {
            panic!("{ev:?}")
        };
        assert_eq!(changes, vec![change("shop", "app", "", Kind::Added)]);

        let mut gone = Reloader::new(t.path().join("nope"), Fake::default());
        let ev = gone.reload().await;
        assert!(
            matches!(&ev, DevEvent::Failed { error, .. } if error.code == "dev.path_missing"),
            "{ev:?}"
        );
    }
}
