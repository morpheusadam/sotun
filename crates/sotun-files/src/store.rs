//! The storage seam. The platform only ever sees `FileStore`; keys are built by the service
//! from the tenant id and a fresh uuid, never from user input.

use std::path::PathBuf;

use futures_util::future::BoxFuture;
use sotun_types::{Error, Result};

pub trait FileStore: Send + Sync + 'static {
    fn put(&self, key: String, bytes: Vec<u8>, content_type: String) -> BoxFuture<'_, Result<()>>;
    fn get(&self, key: String) -> BoxFuture<'_, Result<Vec<u8>>>;
    /// Deleting a key that does not exist is not an error.
    fn delete(&self, key: String) -> BoxFuture<'_, Result<()>>;
}

pub(crate) fn storage_failed(what: &str, e: impl std::fmt::Display) -> Error {
    tracing::error!(error = %e, "file storage: {what}");
    Error::new(500, "file.storage_failed").detail("the file store failed; see the server log")
}

/// A storage key is `/`-separated segments of `[A-Za-z0-9._-]`; no empty segment, none that
/// starts with `.` (so no `.` / `..`), at most 512 bytes.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 512
        && key.split('/').all(|seg| {
            !seg.is_empty()
                && !seg.starts_with('.')
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
}

pub struct LocalDiskStore {
    root: PathBuf,
}

impl LocalDiskStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn path(&self, key: &str) -> Result<PathBuf> {
        if !valid_key(key) {
            return Err(Error::bad_request("file.bad_key").detail("invalid storage key"));
        }
        Ok(key.split('/').fold(self.root.clone(), |p, s| p.join(s)))
    }
}

impl FileStore for LocalDiskStore {
    fn put(&self, key: String, bytes: Vec<u8>, _content_type: String) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let path = self.path(&key)?;
            if let Some(dir) = path.parent() {
                tokio::fs::create_dir_all(dir)
                    .await
                    .map_err(|e| storage_failed("create dir", e))?;
            }
            // Write beside the target and rename, so a reader never sees half a file.
            let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
            tokio::fs::write(&tmp, &bytes)
                .await
                .map_err(|e| storage_failed("write", e))?;
            if let Err(e) = tokio::fs::rename(&tmp, &path).await {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(storage_failed("rename", e));
            }
            Ok(())
        })
    }

    fn get(&self, key: String) -> BoxFuture<'_, Result<Vec<u8>>> {
        Box::pin(async move {
            let path = self.path(&key)?;
            match tokio::fs::read(&path).await {
                Ok(b) => Ok(b),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    Err(Error::not_found("file.not_found"))
                }
                Err(e) => Err(storage_failed("read", e)),
            }
        })
    }

    fn delete(&self, key: String) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let path = self.path(&key)?;
            match tokio::fs::remove_file(&path).await {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(storage_failed("delete", e)),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_cannot_escape_the_root() {
        for bad in [
            "", "/", "../x", "a/../b", "a//b", "/abs", "a/./b", ".hidden", "a/.b", "a\\b", "a b",
            "a/b/", "é",
        ] {
            assert!(!valid_key(bad), "{bad:?} must be rejected");
        }
        assert!(valid_key("0193-aa/2026/0193-bb"));
        assert!(valid_key("a.b_c-d/e"));
    }

    #[tokio::test]
    async fn local_roundtrip_and_delete() {
        let dir = std::env::temp_dir().join(format!("sotun-files-{}", uuid::Uuid::new_v4()));
        let s = LocalDiskStore::new(&dir);
        s.put("t1/2026/f1".into(), b"hello".to_vec(), "text/plain".into())
            .await
            .unwrap();
        assert_eq!(s.get("t1/2026/f1".into()).await.unwrap(), b"hello");
        s.delete("t1/2026/f1".into()).await.unwrap();
        s.delete("t1/2026/f1".into()).await.unwrap();
        let e = s.get("t1/2026/f1".into()).await.unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (404, "file.not_found"));
        let e = s.put("../x".into(), vec![], "x".into()).await.unwrap_err();
        assert_eq!(e.code, "file.bad_key");
        // no temp files are left behind
        let left: Vec<_> = std::fs::read_dir(dir.join("t1/2026")).unwrap().collect();
        assert!(left.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
