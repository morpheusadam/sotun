//! # sotun-tenancy
//!
//! Workspaces ("tenants"). Every tenant-scoped HTTP route lives under `/api/v1/t/{slug}/...`
//! and takes a [`TenantCtx`] extractor: it authenticates the user, resolves the slug, loads the
//! caller's roles from `sotun.memberships` and yields a ready [`Principal`] (user + tenant +
//! roles). Non-members get 404 (no existence leak).
//!
//! Built-in roles: `owner`, `admin`, `member`. Apps add their own (`crm.sales`).

mod routes;
pub mod service;

pub use routes::router;
pub use service::{Member, OptTenantCtx, Tenant, TenantCtx, set_public_tenants};
