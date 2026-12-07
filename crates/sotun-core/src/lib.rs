//! # sotun-core
//!
//! HTTP glue shared by door crates (server, auth, tenancy, ...):
//! - [`ApiError`]: `sotun_types::Error` rendered as RFC 9457 `application/problem+json`.
//! - [`Json`]: JSON extractor whose rejections are problem+json too.
//! - [`Config`]: settings from the environment (`.env` is loaded by [`Config::from_env`]).
//! - [`secret`]: random secrets, sha256 hashing, cookie helpers.

pub mod config;
pub mod error;
pub mod secret;

pub use config::{Config, RunEnv};
pub use error::{ApiError, ApiResult, Json};
pub use sotun_types::{Door, Error, FieldError, Principal, Result};
