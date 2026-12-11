//! A workspace backup holds rows only, so a record's `file` field would point at nothing on
//! another server. [`FileService::pack_backup`] appends the bytes of every file the rows refer to,
//! one `{"table":"_file","row":{…}}` line each; [`FileService::unpack_backup`] takes those lines
//! out again before the rows are imported, storing the files this workspace does not hold.
//!
//! No authorization of their own: call them from a capability that already allowed a backup.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use sotun_kernel::Ctx;
use sotun_types::Result;
use sqlx::PgPool;
use uuid::Uuid;

use crate::service::{FileService, bad_input};

/// Table name of the lines that carry file bytes.
pub const FILE_TABLE: &str = "_file";

/// `(id, name, content_type)` of each file field among the columns of one backup line.
fn file_fields(line: &Value) -> impl Iterator<Item = (Uuid, &str, &str)> {
    line.get("row")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|row| row.values())
        .filter_map(|v| {
            v.get("sha256")?.as_str()?;
            Some((
                Uuid::try_parse(v.get("id")?.as_str()?).ok()?,
                v.get("name")?.as_str()?,
                v.get("content_type")?.as_str()?,
            ))
        })
}

impl FileService {
    /// `ndjson` with one line per referenced file added. A file that is gone is left out.
    pub async fn pack_backup(&self, pool: &PgPool, ctx: &Ctx, ndjson: &str) -> Result<String> {
        let mut seen = BTreeSet::new();
        let mut out = ndjson.to_string();
        for line in ndjson.lines().filter(|l| l.contains("\"sha256\"")) {
            let Ok(line) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            for (id, name, content_type) in file_fields(&line) {
                if !seen.insert(id) {
                    continue;
                }
                let field = json!({ "id": id });
                let Some(url) = self.data_url(pool, ctx, &field).await? else {
                    continue;
                };
                let Some((_, data)) = url.split_once(";base64,") else {
                    continue;
                };
                let row = json!({
                    "id": id, "name": name, "content_type": content_type, "data_base64": data,
                });
                out.push_str(&format!("{{\"table\":\"{FILE_TABLE}\",\"row\":{row}}}\n"));
            }
        }
        Ok(out)
    }

    /// The rows of a packed backup, pointing at files of this workspace, and the ids of the files
    /// stored now (delete them with [`FileService::delete`] if the import fails). Rows are left as
    /// text, so numbers keep every digit.
    pub async fn unpack_backup(
        &self,
        pool: &PgPool,
        ctx: &Ctx,
        ndjson: &str,
    ) -> Result<(String, Vec<Uuid>)> {
        let marker = format!("\"{FILE_TABLE}\"");
        let mut rows = String::with_capacity(ndjson.len());
        let mut files = Vec::new();
        for line in ndjson.lines() {
            let file = line
                .contains(&marker)
                .then(|| serde_json::from_str::<Value>(line).ok())
                .flatten()
                .filter(|v| v["table"] == FILE_TABLE);
            match file {
                Some(v) => files.push(v),
                None => {
                    rows.push_str(line);
                    rows.push('\n');
                }
            }
        }
        let mut stored = Vec::new();
        for file in files {
            let row = &file["row"];
            let Some(old) = row["id"].as_str().and_then(|s| Uuid::try_parse(s).ok()) else {
                return Err(bad_input("/content", "a file line has no id"));
            };
            match self.get(pool, ctx, old).await {
                Ok(_) => continue,
                Err(e) if e.status == 404 => {}
                Err(e) => return Err(e),
            }
            match self.attach(pool, ctx, row).await {
                Ok(field) => {
                    let new = field["id"].as_str().unwrap_or_default();
                    rows = rows.replace(&old.to_string(), new);
                    stored.extend(Uuid::try_parse(new));
                }
                Err(e) => {
                    for id in stored {
                        let _ = self.delete(pool, ctx, id).await;
                    }
                    return Err(e);
                }
            }
        }
        Ok((rows, stored))
    }
}
