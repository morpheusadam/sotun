//! Finding and loading the app definitions `sotun dev` serves.
//!
//! The path given on the command line is either one app folder (it has `app.yaml`) or a folder of
//! apps (every sub-folder with an `app.yaml`). A folder of apps is re-scanned on every reload, so a
//! new app folder appears without a restart.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use sotun_authz::PolicySet;
use sotun_model::AppDef;
use sotun_types::{Error, Result};

/// Everything the engine is built from, loaded and validated.
pub struct Loaded {
    pub apps: Vec<AppDef>,
    pub policies: PolicySet,
    /// Hash of the definition files this was loaded from.
    pub fingerprint: u64,
}

/// The app folders under `root`, sorted. `dev.path_missing` / `dev.no_apps` when there are none.
pub fn resolve_dirs(root: &Path) -> Result<Vec<PathBuf>> {
    if !root.is_dir() {
        return Err(Error::bad_request("dev.path_missing")
            .detail(format!("{} is not a folder", root.display())));
    }
    if root.join("app.yaml").is_file() {
        return Ok(vec![root.to_path_buf()]);
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .map_err(|e| {
            Error::bad_request("dev.path_missing").detail(format!("{}: {e}", root.display()))
        })?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("app.yaml").is_file())
        .collect();
    dirs.sort();
    if dirs.is_empty() {
        return Err(Error::bad_request("dev.no_apps").detail(format!(
            "{} has no app.yaml and no app sub-folder (create one with `sotun new <app>`)",
            root.display()
        )));
    }
    Ok(dirs)
}

fn is_yaml(p: &Path) -> bool {
    p.extension().is_some_and(|x| x == "yaml" || x == "yml")
}

fn collect(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.filter_map(|e| e.ok()) {
        let p = e.path();
        if p.is_dir() && depth < 4 {
            collect(&p, depth + 1, out);
        } else if p.is_file() && is_yaml(&p) {
            out.push(p);
        }
    }
}

/// Hash of the paths and contents of every definition file under `dirs`: equal fingerprints mean
/// the same definitions, so a save that changes nothing is not reloaded.
pub fn fingerprint(dirs: &[PathBuf]) -> u64 {
    let mut files = vec![];
    for d in dirs {
        collect(d, 0, &mut files);
    }
    files.sort();
    let mut h = DefaultHasher::new();
    for f in &files {
        f.hash(&mut h);
        std::fs::read(f).unwrap_or_default().hash(&mut h);
    }
    h.finish()
}

/// Load, validate and cross-check everything under `root` (the same checks as `sotun validate`).
/// The files are read twice (fingerprint, then parse); the fingerprint is taken first, so a file
/// edited in between only causes one more reload, never a missed one.
pub fn load(root: &Path) -> Result<Loaded> {
    let dirs = resolve_dirs(root)?;
    let fingerprint = fingerprint(&dirs);
    let (apps, policies) = sotun_server::load_app_dirs(&dirs)?;
    Ok(Loaded {
        apps,
        policies,
        fingerprint,
    })
}

/// A scratch folder for tests, removed on drop.
#[cfg(test)]
pub(crate) struct TempDir(pub PathBuf);

#[cfg(test)]
impl TempDir {
    pub fn new(tag: &str) -> Self {
        let p =
            std::env::temp_dir().join(format!("sotun-dev-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&p).expect("temp dir");
        Self(p)
    }
    pub fn write(&self, rel: &str, body: &str) {
        let f = self.0.join(rel);
        std::fs::create_dir_all(f.parent().expect("parent")).expect("mkdir");
        std::fs::write(f, body).expect("write");
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}

#[cfg(test)]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A valid one-model app in `dir/<app>`, for tests.
#[cfg(test)]
pub(crate) fn write_app(dir: &TempDir, app: &str, name_field: &str) {
    dir.write(
        &format!("{app}/app.yaml"),
        &format!("app: {app}\nversion: 0.1.0\ntitle: {app}\n"),
    );
    dir.write(
        &format!("{app}/models/item.yaml"),
        &format!(
            "title: Item\ntitle_plural: Items\ndisplay: name\nfields:\n  name: {name_field}\n"
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_app_and_folder_of_apps() {
        let t = TempDir::new("resolve");
        write_app(&t, "crm", "{ type: string }");
        write_app(&t, "shop", "{ type: string }");
        t.write("notes/readme.txt", "not an app");
        let d = resolve_dirs(t.path()).unwrap();
        assert_eq!(d.len(), 2);
        assert!(d[0].ends_with("crm") && d[1].ends_with("shop"));
        let one = resolve_dirs(&t.path().join("crm")).unwrap();
        assert_eq!(one, vec![t.path().join("crm")]);
    }

    #[test]
    fn missing_and_empty_paths_have_codes() {
        let t = TempDir::new("missing");
        let e = resolve_dirs(&t.path().join("nope")).unwrap_err();
        assert_eq!(e.code, "dev.path_missing");
        let e = resolve_dirs(t.path()).unwrap_err();
        assert_eq!(e.code, "dev.no_apps");
    }

    #[test]
    fn fingerprint_follows_the_content() {
        let t = TempDir::new("fp");
        write_app(&t, "crm", "{ type: string }");
        let dirs = resolve_dirs(t.path()).unwrap();
        let a = fingerprint(&dirs);
        assert_eq!(a, fingerprint(&dirs));
        write_app(&t, "crm", "{ type: string, required: true }");
        let b = fingerprint(&dirs);
        assert_ne!(a, b);
        t.write("crm/notes.txt", "ignored: not yaml");
        assert_eq!(b, fingerprint(&dirs));
        t.write("crm/policies.yaml", "permit: []\n");
        assert_ne!(b, fingerprint(&dirs));
    }

    #[test]
    fn load_validates_like_sotun_validate() {
        let t = TempDir::new("load");
        write_app(&t, "crm", "{ type: string }");
        let l = load(t.path()).unwrap();
        assert_eq!(l.apps.len(), 1);
        assert_eq!(l.apps[0].app, "crm");

        write_app(&t, "crm", "{ type: no_such_type }");
        let e = load(t.path()).err().expect("invalid definition");
        assert!(!e.errors.is_empty(), "field errors carry the paths");
        assert!(e.errors.iter().any(|f| f.path.contains("name")), "{e:?}");
    }
}
