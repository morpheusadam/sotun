use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use sotun_kernel::Ctx;
use sotun_types::{Error, FieldError, Result};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::config::{Backend, FilesConfig};
use crate::s3::{S3Store, sha256_hex};
use crate::store::{ByteStream, FileStore, LocalDiskStore};

/// Photo size limit and quotas for non-admin uploaders (see `member_guard`).
const MEMBER_MAX: u64 = 10 * 1024 * 1024;
const MEMBER_PER_DAY: i64 = 30;
const GUEST_PER_HOUR: i64 = 200;

#[derive(Debug, Clone)]
struct Row {
    id: Uuid,
    storage_key: String,
    name: String,
    content_type: String,
    size: i64,
    sha256: String,
    created_at: OffsetDateTime,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Row {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("id")?,
            storage_key: row.try_get("storage_key")?,
            name: row.try_get("name")?,
            content_type: row.try_get("content_type")?,
            size: row.try_get("size")?,
            sha256: row.try_get("sha256")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

/// What clients see (and what a model `file` field stores).
#[derive(Debug, Clone)]

pub struct FileMeta {
    pub id: Uuid,
    pub name: String,
    pub content_type: String,
    pub size: i64,
    pub sha256: String,
    pub created_at: OffsetDateTime,
}

impl FileMeta {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "content_type": self.content_type,
            "size": self.size,
            "sha256": self.sha256,
            "created_at": self.created_at
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default(),
        })
    }
}

impl From<&Row> for FileMeta {
    fn from(r: &Row) -> Self {
        Self {
            id: r.id,
            name: r.name.clone(),
            content_type: r.content_type.clone(),
            size: r.size,
            sha256: r.sha256.clone(),
            created_at: r.created_at,
        }
    }
}

/// An upload collected on disk, waiting for `files.file.upload`. Dropping it removes the file.
#[derive(Debug)]
pub(crate) struct Staged {
    pub path: PathBuf,
    pub tenant: Option<Uuid>,
    pub size: u64,
    pub sha256: String,
    /// The first bytes, for content sniffing.
    pub head: Vec<u8>,
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub struct FileService {
    store: Arc<dyn FileStore>,
    staged: Mutex<HashMap<Uuid, Staged>>,
    max_media_bytes: usize,
    max_bytes: usize,
    allowed: Vec<String>,
}

impl FileService {
    pub fn new(store: Arc<dyn FileStore>, max_bytes: usize, allowed: Vec<String>) -> Self {
        Self {
            store,
            staged: Mutex::default(),
            max_media_bytes: max_bytes,
            max_bytes,
            allowed,
        }
    }

    /// A separate (usually larger) limit for `audio/*` and `video/*`.
    pub fn with_media_limit(mut self, max: usize) -> Self {
        self.max_media_bytes = max;
        self
    }

    /// The upload limit for a media type.
    pub fn limit_for(&self, content_type: &str) -> usize {
        if is_media(&media_type(content_type)) {
            self.max_media_bytes
        } else {
            self.max_bytes
        }
    }

    pub(crate) fn staging_dir(&self) -> PathBuf {
        self.store.staging_dir()
    }

    /// Keep a staged upload until the returned ticket is dropped.
    pub(crate) fn stage(self: &Arc<Self>, staged: Staged) -> Ticket {
        let id = Uuid::new_v4();
        self.staged.lock().expect("staged").insert(id, staged);
        Ticket {
            service: self.clone(),
            id,
        }
    }

    pub fn from_config(cfg: FilesConfig) -> Result<Self> {
        let store: Arc<dyn FileStore> = match cfg.backend {
            Backend::Local(dir) => Arc::new(LocalDiskStore::new(dir)),
            Backend::S3(s3) => Arc::new(S3Store::new(s3)?),
        };
        Ok(Self::new(store, cfg.max_bytes, cfg.allowed).with_media_limit(cfg.max_media_bytes))
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Size, type allowlist and content sniffing. Returns the normalised media type.
    pub fn check(&self, declared: &str, bytes: &[u8]) -> Result<String> {
        self.check_parts(declared, bytes.len() as u64, bytes)
    }

    /// Type allowlist and size limit, as far as they are known before the bytes are.
    pub(crate) fn check_type(&self, declared: &str, size: u64) -> Result<String> {
        let ct = media_type(declared);
        let max = self.limit_for(&ct);
        if size > max as u64 {
            return Err(Error::new(413, "file.too_large").detail(format!(
                "the file is {size} bytes; the limit is {max} bytes"
            )));
        }
        let ok = ct.contains('/')
            && self.allowed.iter().any(|a| {
                a == "*/*"
                    || *a == ct
                    || a.strip_suffix("/*")
                        .is_some_and(|t| ct.strip_prefix(t).is_some_and(|r| r.starts_with('/')))
            });
        if !ok {
            return Err(Error::new(415, "file.type_not_allowed")
                .detail(format!("media type `{ct}` is not allowed here")));
        }
        Ok(ct)
    }

    /// `head` is the start of the file (all of it is fine too).
    fn check_parts(&self, declared: &str, size: u64, bytes: &[u8]) -> Result<String> {
        if size == 0 {
            return Err(Error::bad_request("file.empty").detail("the file is empty"));
        }
        let ct = self.check_type(declared, size)?;
        if let Some(magic) = magic_of(&ct)
            && !magic(bytes)
        {
            return Err(Error::new(415, "file.type_mismatch")
                .detail(format!("the content does not look like `{ct}`")));
        }
        Ok(ct)
    }

    /// Limits for a caller who is not a workspace admin but was granted `files.file.upload` by an
    /// app policy (DP App: customers and guests attach a photo to a booking). Images only, at most
    /// `MEMBER_MAX` bytes each, and a per-uploader quota (a signed-in user per day, anonymous
    /// callers of the workspace per hour). `size` 0 means not known yet. Admins and runners are not limited.
    pub(crate) async fn member_guard(
        &self,
        pool: &PgPool,
        ctx: &Ctx,
        declared: &str,
        size: u64,
    ) -> Result<()> {
        // `sotun.runner` is the trusted worker role (renders GIFs, cuts video): not a photo uploader.
        if ctx.principal.is_tenant_admin() || ctx.principal.has_role("sotun.runner") {
            return Ok(());
        }
        let ct = media_type(declared);
        if !matches!(
            ct.as_str(),
            "image/jpeg" | "image/png" | "image/webp" | "image/heic" | "image/heif"
        ) {
            return Err(Error::new(415, "file.member_images_only")
                .detail("this account may upload photos (jpeg, png, webp, heic) only"));
        }
        if size > MEMBER_MAX {
            return Err(Error::new(413, "file.too_large")
                .detail(format!("the limit is {MEMBER_MAX} bytes")));
        }
        let signed_in = ctx.principal.user_id.is_some();
        let (window, cap) = if signed_in {
            ("1 day", MEMBER_PER_DAY)
        } else {
            ("1 hour", GUEST_PER_HOUR)
        };
        let mut tx = sotun_db::begin(pool, &ctx.principal).await?;
        let used: i64 = sqlx::query_scalar(
            "select count(*) from sotun.files
             where created_by is not distinct from sotun.uid()
               and created_at > now() - $1::interval",
        )
        .bind(window)
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        if used >= cap {
            return Err(
                Error::new(429, "file.upload_quota").detail("too many uploads, try again later")
            );
        }
        Ok(())
    }

    fn tenant(ctx: &Ctx) -> Result<Uuid> {
        ctx.principal
            .tenant_id
            .ok_or_else(|| Error::bad_request("tenant.required"))
    }

    /// Upload by trusted app code (a command that renders or records media): no member limits.
    pub async fn upload(
        &self,
        pool: &PgPool,
        ctx: &Ctx,
        name: &str,
        declared_type: &str,
        bytes: Vec<u8>,
    ) -> Result<FileMeta> {
        self.upload_as(pool, ctx, name, declared_type, bytes, false)
            .await
    }
    /// Upload on behalf of the caller: member_guard applies (photos only, size, quota).
    pub async fn upload_guarded(
        &self,
        pool: &PgPool,
        ctx: &Ctx,
        name: &str,
        declared_type: &str,
        bytes: Vec<u8>,
    ) -> Result<FileMeta> {
        self.upload_as(pool, ctx, name, declared_type, bytes, true)
            .await
    }
    async fn upload_as(
        &self,
        pool: &PgPool,
        ctx: &Ctx,
        name: &str,
        declared_type: &str,
        bytes: Vec<u8>,
        guarded: bool,
    ) -> Result<FileMeta> {
        let tenant = Self::tenant(ctx)?;
        let ct = self.check(declared_type, &bytes)?;
        let (id, key) = new_key(tenant);
        let sha = sha256_hex(&bytes);
        let size = bytes.len() as i64;
        self.store.put(key.clone(), bytes, ct.clone()).await?;
        self.record(pool, ctx, id, key, name, ct, size, sha, guarded)
            .await
    }

    pub(crate) async fn upload_staged(
        &self,
        pool: &PgPool,
        ctx: &Ctx,
        name: &str,
        declared_type: &str,
        ticket: Uuid,
    ) -> Result<FileMeta> {
        let tenant = Self::tenant(ctx)?;
        let staged = {
            let mut all = self.staged.lock().expect("staged");
            match all.get(&ticket) {
                Some(s) if s.tenant == Some(tenant) => all.remove(&ticket),
                _ => None,
            }
        }
        .ok_or_else(|| bad_input("/upload_ticket", "unknown upload ticket"))?;
        let ct = self.check_parts(declared_type, staged.size, &staged.head)?;
        let (id, key) = new_key(tenant);
        let sha = staged.sha256.clone();
        let size = staged.size as i64;
        self.store
            .put_file(key.clone(), &staged.path, sha.clone(), ct.clone())
            .await?;
        self.record(pool, ctx, id, key, name, ct, size, sha, true)
            .await
    }

    /// The metadata row and audit entry of bytes already stored under `key`.
    #[allow(clippy::too_many_arguments)]
    async fn record(
        &self,
        pool: &PgPool,
        ctx: &Ctx,
        id: Uuid,
        key: String,
        name: &str,
        ct: String,
        size: i64,
        sha: String,
        guarded: bool,
    ) -> Result<FileMeta> {
        let name = clean_name(name);
        let guard = if guarded {
            self.member_guard(pool, ctx, &ct, size as u64).await
        } else {
            Ok(())
        };
        let rec = async {
            guard?;
            let mut tx = sotun_db::begin(pool, &ctx.principal).await?;
            let row: Row = sqlx::query_as(
                "insert into sotun.files (id, tenant_id, storage_key, name, content_type, size, sha256, created_by)
                 values ($1, sotun.tid(), $2, $3, $4, $5, $6, sotun.uid())
                 returning id, storage_key, name, content_type, size, sha256, created_at",
            )
            .bind(id)
            .bind(&key)
            .bind(&name)
            .bind(&ct)
            .bind(size)
            .bind(&sha)
            .fetch_one(tx.conn())
            .await?;
            sotun_db::audit(
                &mut tx,
                ctx.door,
                "files.file.upload",
                Some(&format!("files.file:{id}")),
                json!({ "content_type": ct, "size": size }),
                Some(&ctx.request_id),
            )
            .await?;
            tx.commit().await?;
            Ok::<_, Error>(FileMeta::from(&row))
        }
        .await;
        if rec.is_err() {
            let _ = self.store.delete(key).await;
        }
        rec
    }

    async fn row(&self, pool: &PgPool, ctx: &Ctx, id: Uuid) -> Result<Row> {
        let tenant = Self::tenant(ctx)?;
        let mut tx = sotun_db::begin(pool, &ctx.principal).await?;
        let row: Option<Row> =
            sqlx::query_as(
                "select id, storage_key, name, content_type, size, sha256, created_at from sotun.files where id = $1",
            )
                .bind(id)
                .fetch_optional(tx.conn())
                .await?;
        tx.commit().await?;
        let row = row.ok_or_else(|| Error::not_found("file.not_found"))?;
        // Belt and braces next to row level security: the key must sit under this tenant.
        if !row.storage_key.starts_with(&format!("{tenant}/")) {
            return Err(Error::not_found("file.not_found"));
        }
        Ok(row)
    }

    pub async fn get(&self, pool: &PgPool, ctx: &Ctx, id: Uuid) -> Result<FileMeta> {
        Ok(FileMeta::from(&self.row(pool, ctx, id).await?))
    }

    pub async fn download(
        &self,
        pool: &PgPool,
        ctx: &Ctx,
        id: Uuid,
    ) -> Result<(FileMeta, Vec<u8>)> {
        let row = self.row(pool, ctx, id).await?;
        let bytes = self.store.get(row.storage_key.clone()).await?;
        Ok((FileMeta::from(&row), bytes))
    }

    /// A signed URL (`/api/v1/dl/{token}`, no login needed) for one file of the caller's tenant,
    /// for tools that cannot send one (video editors). Rights are checked again on every request.
    /// Returns the URL and its expiry (unix seconds); `ttl_secs` is clamped to a day.
    pub async fn signed_url(
        &self,
        pool: &PgPool,
        ctx: &Ctx,
        id: Uuid,
        ttl_secs: i64,
    ) -> Result<(String, i64)> {
        self.row(pool, ctx, id).await?;
        let user = ctx.principal.require_user()?;
        let mut tx = sotun_db::begin(pool, &ctx.principal).await?;
        let slug: String =
            sqlx::query_scalar("select slug from sotun.tenants where id = sotun.tid()")
                .fetch_one(tx.conn())
                .await?;
        tx.commit().await?;
        let exp = OffsetDateTime::now_utc().unix_timestamp() + ttl_secs.clamp(1, 86_400);
        let token = crate::signed::issue(crate::http::link_key(), &slug, id, user, exp);
        Ok((format!("/api/v1/dl/{token}"), exp))
    }
    /// Metadata plus a way to read the bytes. No authorization of its own: call it only after
    /// `files.file.download` allowed this principal.
    pub(crate) async fn locate(
        &self,
        pool: &PgPool,
        ctx: &Ctx,
        id: Uuid,
    ) -> Result<(FileMeta, String)> {
        let row = self.row(pool, ctx, id).await?;
        Ok((FileMeta::from(&row), row.storage_key))
    }

    pub(crate) async fn read(&self, key: String, range: Option<(u64, u64)>) -> Result<ByteStream> {
        self.store.read(key, range).await
    }

    /// Newest first. `before_id` is the `next_before_id` of the previous page.
    pub async fn list(
        &self,
        pool: &PgPool,
        ctx: &Ctx,
        limit: i64,
        before_id: Option<Uuid>,
    ) -> Result<(Vec<FileMeta>, Option<Uuid>)> {
        Self::tenant(ctx)?;
        let limit = limit.clamp(1, 200);
        let mut tx = sotun_db::begin(pool, &ctx.principal).await?;
        let rows: Vec<Row> = sqlx::query_as(
            "select id, storage_key, name, content_type, size, sha256, created_at from sotun.files
             where ($1::uuid is null or id < $1) order by id desc limit $2",
        )
        .bind(before_id)
        .bind(limit + 1)
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let more = rows.len() as i64 > limit;
        let page: Vec<FileMeta> = rows
            .iter()
            .take(limit as usize)
            .map(FileMeta::from)
            .collect();
        let next = if more {
            page.last().map(|m| m.id)
        } else {
            None
        };
        Ok((page, next))
    }

    pub async fn delete(&self, pool: &PgPool, ctx: &Ctx, id: Uuid) -> Result<()> {
        let row = self.row(pool, ctx, id).await?;
        let mut tx = sotun_db::begin(pool, &ctx.principal).await?;
        let n = sqlx::query("delete from sotun.files where id = $1")
            .bind(id)
            .execute(tx.conn())
            .await?
            .rows_affected();
        if n == 0 {
            return Err(Error::not_found("file.not_found"));
        }
        sotun_db::audit(
            &mut tx,
            ctx.door,
            "files.file.delete",
            Some(&format!("files.file:{id}")),
            json!({ "content_type": row.content_type, "size": row.size }),
            Some(&ctx.request_id),
        )
        .await?;
        tx.commit().await?;
        // Metadata is gone; a failed byte delete only leaves an unreachable orphan.
        if let Err(e) = self.store.delete(row.storage_key).await {
            tracing::warn!(error = %e, file = %id, "file bytes could not be deleted");
        }
        Ok(())
    }
}

/// Strip any path, control characters and over-long names; never empty.
pub(crate) fn clean_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let s: String = base.chars().filter(|c| !c.is_control()).take(200).collect();
    let s = s.trim().trim_start_matches('.').trim().to_string();
    if s.is_empty() { "file".into() } else { s }
}

type Magic = fn(&[u8]) -> bool;

/// A staged upload that is forgotten (and its file removed) when this is dropped.
pub(crate) struct Ticket {
    service: Arc<FileService>,
    pub id: Uuid,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if let Ok(mut all) = self.service.staged.lock() {
            all.remove(&self.id);
        }
    }
}

/// The key never contains user input: tenant id, year, fresh id.
fn new_key(tenant: Uuid) -> (Uuid, String) {
    let id = Uuid::now_v7();
    let key = format!("{tenant}/{}/{id}", OffsetDateTime::now_utc().year());
    (id, key)
}

fn media_type(declared: &str) -> String {
    declared
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

pub(crate) fn is_media(ct: &str) -> bool {
    ct.starts_with("audio/") || ct.starts_with("video/")
}

fn magic_of(ct: &str) -> Option<Magic> {
    Some(match ct {
        "image/png" => |b| b.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => |b| b.starts_with(&[0xFF, 0xD8, 0xFF]),
        "image/gif" => |b| b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a"),
        "image/webp" => |b| b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP",
        "application/pdf" => |b| b.starts_with(b"%PDF-"),
        // a zip (and the Office formats, which are zips) starts with a local-file header, or with
        // the end-of-archive record when it is empty
        "application/zip"
        | "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        | "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
            |b| b.starts_with(b"PK\x03\x04") || b.starts_with(b"PK\x05\x06")
        }
        "audio/mpeg" => {
            |b| b.starts_with(b"ID3") || (b.len() >= 2 && b[0] == 0xFF && b[1] & 0xE0 == 0xE0)
        }
        "audio/wav" => |b| b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WAVE",
        "audio/ogg" => |b| b.starts_with(b"OggS"),
        "audio/mp4" | "video/mp4" => |b| b.len() >= 8 && &b[4..8] == b"ftyp",
        "audio/webm" | "video/webm" => |b| b.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]),
        _ => return None,
    })
}

/// `Error::validation` for one missing or bad input property.
pub(crate) fn bad_input(path: &str, msg: &str) -> Error {
    Error::validation(vec![FieldError::new(path, "validation.invalid", msg)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_ALLOWED;

    fn svc(max: usize) -> FileService {
        let allowed = DEFAULT_ALLOWED.split(',').map(str::to_string).collect();
        FileService::new(Arc::new(LocalDiskStore::new("/nonexistent")), max, allowed)
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    #[test]
    fn limits_and_types() {
        let s = svc(20);
        assert_eq!(s.check("image/png; charset=x", PNG).unwrap(), "image/png");
        assert_eq!(s.check("IMAGE/PNG", PNG).unwrap(), "image/png");
        assert_eq!(s.check("image/png", b"").unwrap_err().code, "file.empty");
        let big = s.check("text/plain", &[b'a'; 21]).unwrap_err();
        assert_eq!((big.status, big.code.as_str()), (413, "file.too_large"));
        for bad in [
            "text/html",
            "image/svg+xml",
            "application/x-msdownload",
            "nonsense",
            "",
        ] {
            let e = s.check(bad, b"abc").unwrap_err();
            assert_eq!(
                (e.status, e.code.as_str()),
                (415, "file.type_not_allowed"),
                "{bad}"
            );
        }
        let e = s.check("image/png", b"<html>").unwrap_err();
        assert_eq!(e.code, "file.type_mismatch");
        assert_eq!(
            s.check("application/pdf", b"%PDF-1.7").unwrap(),
            "application/pdf"
        );
        assert_eq!(
            s.check("application/pdf", b"MZ....").unwrap_err().code,
            "file.type_mismatch"
        );
    }

    #[test]
    fn zip_and_office_types_need_a_zip_header() {
        let s = svc(100);
        for ct in [
            "application/zip",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ] {
            assert_eq!(s.check(ct, b"PK\x03\x04rest").unwrap(), ct);
            assert!(s.check(ct, b"PK\x05\x06empty").is_ok());
            assert_eq!(
                s.check(ct, b"MZ\x90\x00 not a zip").unwrap_err().code,
                "file.type_mismatch",
                "{ct}"
            );
        }
    }

    #[test]
    fn wildcards_in_the_allowlist() {
        let any = FileService::new(Arc::new(LocalDiskStore::new("/x")), 100, vec!["*/*".into()]);
        assert!(any.check("application/x-anything", b"a").is_ok());
        let imgs = FileService::new(
            Arc::new(LocalDiskStore::new("/x")),
            100,
            vec!["image/*".into()],
        );
        assert!(imgs.check("image/avif", b"a").is_ok());
        assert!(imgs.check("imagex/avif", b"a").is_err());
        assert!(imgs.check("text/plain", b"a").is_err());
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("../../etc/passwd"), "passwd");
        assert_eq!(clean_name("C:\\x\\a.pdf"), "a.pdf");
        assert_eq!(clean_name("  .hidden "), "hidden");
        assert_eq!(clean_name(""), "file");
        assert_eq!(clean_name("a\nb\u{0}.txt"), "ab.txt");
        assert_eq!(clean_name(&"x".repeat(500)).len(), 200);
    }
}
