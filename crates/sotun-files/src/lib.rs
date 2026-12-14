//! # sotun-files
//!
//! Platform battery: file / attachment storage.
//!
//! - [`FileStore`]: the storage seam; [`LocalDiskStore`] and [`S3Store`] (SigV4, any S3-compatible
//!   endpoint) implement it. Chosen by `SOTUN_FILES_BACKEND` ([`FilesConfig`]).
//! - [`FileService`]: size and type limits, content sniffing, tenant-scoped metadata
//!   (`sotun.files`, row level security) and audit rows.
//! - [`FilesPlugin`]: capabilities `files.file.{upload,get,list,download,delete}` (owner `files`,
//!   so `files` is a reserved app id). Every door gets authz and audit for free.
//! - [`router`]: raw-body REST door `POST|GET /api/v1/t/{slug}/files`, `GET|DELETE .../files/{id}`.
//!
//! The raw door streams both ways (uploads go through a staging file) and answers single HTTP
//! `Range` requests; `audio/*` and `video/*` have their own, larger limit.
//!
//! A model `file` field holds the JSON object that `upload` returns (id, name, content type,
//! size, sha256). The engine stores it as opaque JSON.

mod attach;
pub mod config;
mod http;
mod pack;
mod plugin;
pub mod s3;
mod service;
mod signed;
pub mod store;
mod thumb;
mod tls;

pub use config::{Backend, FilesConfig, S3Config};
pub use http::router;
pub use pack::FILE_TABLE;
pub use plugin::FilesPlugin;
pub use s3::S3Store;
pub use service::{FileMeta, FileService};
pub use store::{ByteStream, FileStore, LocalDiskStore};
