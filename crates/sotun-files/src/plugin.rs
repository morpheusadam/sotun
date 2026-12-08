use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Value, json};
use sotun_kernel::{CapabilityDescriptor, Ctx, Manifest, Plugin, Registrar, Tier, handler};
use sotun_types::{Door, Error, Result};
use sqlx::PgPool;
use uuid::Uuid;

use crate::service::{FileService, bad_input};

/// Capabilities `files.file.*`. Owner `files`: no app may use that id.
pub struct FilesPlugin {
    pub service: Arc<FileService>,
}

fn id_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "id": { "type": "string", "format": "uuid" } },
        "required": ["id"],
        "additionalProperties": false
    })
}

fn uuid_of(input: &Value, key: &str) -> Result<Uuid> {
    input
        .get(key)
        .and_then(Value::as_str)
        .and_then(|s| Uuid::try_parse(s).ok())
        .ok_or_else(|| bad_input(&format!("/{key}"), "expected a uuid"))
}

fn text<'a>(input: &'a Value, key: &str) -> Result<&'a str> {
    input
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| bad_input(&format!("/{key}"), "a string is required"))
}

impl Plugin for FilesPlugin {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "files".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            title: "Files and attachments".into(),
            depends_on: vec![],
        }
    }

    fn build(&self, r: &mut Registrar) -> Result<()> {
        let svc = self.service.clone();
        r.capability(
            CapabilityDescriptor::command(
                "files.file.upload",
                "Upload a file",
                Tier::Post,
                json!({
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "File name; any path is dropped." },
                        "content_type": { "type": "string", "description": "Media type, e.g. `application/pdf`." },
                        "data_base64": { "type": "string", "contentEncoding": "base64" }
                    },
                    "required": ["name", "content_type", "data_base64"],
                    "additionalProperties": false
                }),
            )
            .describe("Stores a file for the workspace (size and media-type limits apply) and returns the JSON object to put into a model `file` field. Over REST prefer `POST /api/v1/t/{slug}/files` with the raw bytes."),
            handler({
                let svc = svc.clone();
                move |ctx: Ctx, input: Value| {
                    let svc = svc.clone();
                    async move {
                        let data = text(&input, "data_base64")?;
                        if data.len() > svc.max_bytes() / 3 * 4 + 8 {
                            return Err(Error::new(413, "file.too_large")
                                .detail(format!("the limit is {} bytes", svc.max_bytes())));
                        }
                        let bytes = B64
                            .decode(data)
                            .map_err(|_| bad_input("/data_base64", "not valid base64"))?;
                        let pool = ctx.resource::<PgPool>()?;
                        let meta = svc
                            .upload(&pool, &ctx, text(&input, "name")?, text(&input, "content_type")?, bytes)
                            .await?;
                        Ok(meta.to_json())
                    }
                }
            }),
        );
        r.capability(
            CapabilityDescriptor::query("files.file.get", "File details", id_schema())
                .describe("Name, media type, size and sha256 of one file of this workspace."),
            handler({
                let svc = svc.clone();
                move |ctx: Ctx, input: Value| {
                    let svc = svc.clone();
                    async move {
                        let pool = ctx.resource::<PgPool>()?;
                        Ok(svc
                            .get(&pool, &ctx, uuid_of(&input, "id")?)
                            .await?
                            .to_json())
                    }
                }
            }),
        );
        r.capability(
            CapabilityDescriptor::query(
                "files.file.list",
                "List files",
                json!({
                    "type": "object",
                    "properties": {
                        "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50 },
                        "before_id": { "type": "string", "format": "uuid", "description": "`next_before_id` of the previous page." }
                    },
                    "additionalProperties": false
                }),
            )
            .describe("Files of this workspace, newest first."),
            handler({
                let svc = svc.clone();
                move |ctx: Ctx, input: Value| {
                    let svc = svc.clone();
                    async move {
                        let pool = ctx.resource::<PgPool>()?;
                        let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
                        let before = match input.get("before_id") {
                            None | Some(Value::Null) => None,
                            Some(_) => Some(uuid_of(&input, "before_id")?),
                        };
                        let (items, next) = svc.list(&pool, &ctx, limit, before).await?;
                        Ok(json!({
                            "items": items.iter().map(|m| m.to_json()).collect::<Vec<_>>(),
                            "next_before_id": next,
                        }))
                    }
                }
            }),
        );
        r.capability(
            CapabilityDescriptor::query("files.file.download", "Download a file", id_schema())
                .describe("The bytes of one file, base64 encoded. Over REST use `GET /api/v1/t/{slug}/files/{id}`.")
                .expose(&[Door::Http, Door::Cli]),
            handler({
                let svc = svc.clone();
                move |ctx: Ctx, input: Value| {
                    let svc = svc.clone();
                    async move {
                        let pool = ctx.resource::<PgPool>()?;
                        let (meta, bytes) =
                            svc.download(&pool, &ctx, uuid_of(&input, "id")?).await?;
                        Ok(json!({ "file": meta.to_json(), "data_base64": B64.encode(bytes) }))
                    }
                }
            }),
        );
        r.capability(
            CapabilityDescriptor::command(
                "files.file.delete",
                "Delete a file",
                Tier::Post,
                id_schema(),
            )
            .describe("Removes the file and its bytes. Model fields that still point at it keep a dead reference."),
            handler(move |ctx: Ctx, input: Value| {
                let svc = svc.clone();
                async move {
                    let pool = ctx.resource::<PgPool>()?;
                    let id = uuid_of(&input, "id")?;
                    svc.delete(&pool, &ctx, id).await?;
                    Ok(json!({ "deleted": id }))
                }
            }),
        );
        Ok(())
    }
}
