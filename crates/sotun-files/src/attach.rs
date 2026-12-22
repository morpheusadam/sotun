//! Helpers for a record's `file` field: store a JSON upload, read it back as a `data:` URL, drop it.
//!
//! No authorization of their own: call them from a capability that already allowed the caller to
//! read or change the record.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::Value;
use sotun_kernel::Ctx;
use sotun_types::{Error, Result};
use sqlx::PgPool;
use uuid::Uuid;

use crate::service::{FileService, bad_input};

fn id_of(field: &Value) -> Option<Uuid> {
    field
        .get("id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::try_parse(s).ok())
}

impl FileService {
    /// Store `{name, content_type, data_base64}` and return the value of a model `file` field.
    pub async fn attach(&self, pool: &PgPool, ctx: &Ctx, input: &Value) -> Result<Value> {
        let text = |key: &str| {
            input
                .get(key)
                .and_then(Value::as_str)
                .ok_or_else(|| bad_input(&format!("/{key}"), "a string is required"))
        };
        let (name, ct, data) = (text("name")?, text("content_type")?, text("data_base64")?);
        let max = self.limit_for(ct);
        if data.len() > max / 3 * 4 + 8 {
            return Err(
                Error::new(413, "file.too_large").detail(format!("the limit is {max} bytes"))
            );
        }
        let bytes = B64
            .decode(data)
            .map_err(|_| bad_input("/data_base64", "not valid base64"))?;
        Ok(self
            .upload_guarded(pool, ctx, name, ct, bytes)
            .await?
            .to_json())
    }

    /// `data:<type>;base64,…` of the file a `file` field points at; `None` for an empty field or a
    /// file that is gone.
    pub async fn data_url(
        &self,
        pool: &PgPool,
        ctx: &Ctx,
        field: &Value,
    ) -> Result<Option<String>> {
        let Some(id) = id_of(field) else {
            return Ok(None);
        };
        match self.download(pool, ctx, id).await {
            Ok((meta, bytes)) => Ok(Some(format!(
                "data:{};base64,{}",
                meta.content_type,
                B64.encode(bytes)
            ))),
            Err(e) if e.status == 404 => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Delete the file a `file` field points at. An empty field or a file that is gone is fine.
    pub async fn discard(&self, pool: &PgPool, ctx: &Ctx, field: &Value) -> Result<()> {
        let Some(id) = id_of(field) else {
            return Ok(());
        };
        match self.delete(pool, ctx, id).await {
            Err(e) if e.status != 404 => Err(e),
            _ => Ok(()),
        }
    }
}
