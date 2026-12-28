//! # sotun-auth
//!
//! Identity for every door.
//! - Sessions: 32 random bytes; the client holds base64url (cookie `sotun_session` or
//!   `Authorization: Bearer <value>`), the DB holds `sha256`.
//! - API tokens: `stn_<secret>`, sent as `Authorization: Bearer stn_...`; optional tenant pin.
//! - CSRF: a request authenticated by cookie with an unsafe method must send `X-Sotun: 1`
//!   (a custom header a cross-site form cannot set). Bearer requests need nothing.
//! - [`AuthUser`]: axum extractor (401 when missing). [`MaybeUser`]: optional variant.
//! - [`router`]: `/api/v1/auth/*` routes.

pub mod cache;
pub mod codes;
pub mod google;
pub mod limit;
pub mod lockout;
pub mod password;
mod routes;
pub mod service;
pub mod signup_policy;
pub mod totp;

pub use routes::router;
pub use service::{AuthUser, AuthVia, MaybeUser, SESSION_COOKIE, User};
