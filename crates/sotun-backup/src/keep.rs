//! Backup files kept on the server's disk: one directory per workspace, one file per name.

use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// One kept backup.
#[derive(Debug, Clone)]
pub struct Kept {
    pub name: String,
    pub bytes: u64,
    pub modified: SystemTime,
}

/// A name is one plain file name ending in `.ndjson`, so it cannot leave the directory.
fn valid(name: &str) -> bool {
    name.ends_with(".ndjson")
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn checked(name: &str) -> io::Result<&str> {
    if valid(name) {
        Ok(name)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "bad backup name",
        ))
    }
}

/// Write `content` as `dir/name`, replacing a file of that name; never leaves a half file.
pub fn write(dir: &Path, name: &str, content: &str) -> io::Result<()> {
    let name = checked(name)?;
    std::fs::create_dir_all(dir)?;
    let part = dir.join(format!(".{name}.part"));
    std::fs::write(&part, content)?;
    std::fs::rename(&part, dir.join(name))
}

pub fn read(dir: &Path, name: &str) -> io::Result<String> {
    std::fs::read_to_string(dir.join(checked(name)?))
}

/// Newest first (by name, so give names that sort by date). No directory means no backups.
pub fn list(dir: &Path) -> io::Result<Vec<Kept>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = entry.metadata()?;
        if valid(&name) && meta.is_file() {
            out.push(Kept {
                name,
                bytes: meta.len(),
                modified: meta.modified()?,
            });
        }
    }
    out.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(out)
}

/// Delete backups older than `keep_days` days. The newest one always stays.
pub fn prune(dir: &Path, keep_days: u32, now: SystemTime) -> io::Result<usize> {
    let age = Duration::from_secs(u64::from(keep_days) * 86_400);
    let mut gone = 0;
    for old in list(dir)?.into_iter().skip(1) {
        if now.duration_since(old.modified).is_ok_and(|d| d > age) {
            std::fs::remove_file(dir.join(&old.name))?;
            gone += 1;
        }
    }
    Ok(gone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_lists_and_prunes() {
        let dir = std::env::temp_dir().join(format!("sotun-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(list(&dir).expect("empty").is_empty());
        write(&dir, "backup-2026-01-01.ndjson", "a").expect("write");
        write(&dir, "backup-2026-01-02.ndjson", "bb").expect("write");
        assert!(write(&dir, "../x.ndjson", "no").is_err());
        assert!(read(&dir, "/etc/passwd").is_err());
        let all = list(&dir).expect("list");
        assert_eq!(all[0].name, "backup-2026-01-02.ndjson");
        assert_eq!(all[0].bytes, 2);
        assert_eq!(read(&dir, &all[1].name).expect("read"), "a");
        assert_eq!(prune(&dir, 30, SystemTime::now()).expect("fresh"), 0);
        let later = SystemTime::now() + Duration::from_secs(40 * 86_400);
        assert_eq!(prune(&dir, 30, later).expect("old"), 1);
        assert_eq!(list(&dir).expect("list").len(), 1);
        std::fs::remove_dir_all(&dir).expect("clean");
    }
}
