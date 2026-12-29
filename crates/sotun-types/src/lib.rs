//! Plain shared types: the one error shape (`Error`, rendered as RFC 9457 problem+json by the
//! HTTP door and as a JSON-RPC error by the MCP door), field-level errors with exact paths and
//! fix hints, and the caller identity (`Principal`).
//!
//! This crate depends on no other workspace crate and on no web framework (layer 0).

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// One problem inside a larger error, e.g. one invalid field of a definition file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldError {
    /// JSON-pointer-like path, e.g. `/models/lead/fields/amount/type`.
    pub path: String,
    /// Stable machine code, e.g. `definition.unknown_type`.
    pub code: String,
    /// Human sentence (English).
    pub message: String,
    /// What to change to fix it; agents read this.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl FieldError {
    pub fn new(
        path: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            code: code.into(),
            message: message.into(),
            hint: None,
        }
    }
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

/// The single typed, machine-readable error used by every layer and every door.
///
/// `code` is stable (`<area>.<reason>`); clients branch on it, never on `detail`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Error {
    /// HTTP-like status (400, 401, 403, 404, 409, 412, 422, 429, 500, 503).
    pub status: u16,
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<FieldError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
}

impl Error {
    pub fn new(status: u16, code: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            detail: None,
            errors: Vec::new(),
            retry_after_secs: None,
        }
    }
    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
    pub fn with_errors(mut self, errors: Vec<FieldError>) -> Self {
        self.errors = errors;
        self
    }
    pub fn bad_request(code: impl Into<String>) -> Self {
        Self::new(400, code)
    }
    pub fn unauthorized() -> Self {
        Self::new(401, "auth.unauthorized")
    }
    pub fn forbidden(code: impl Into<String>) -> Self {
        Self::new(403, code)
    }
    /// Also used for "exists but not yours": no existence leak.
    pub fn not_found(code: impl Into<String>) -> Self {
        Self::new(404, code)
    }
    pub fn conflict(code: impl Into<String>) -> Self {
        Self::new(409, code)
    }
    pub fn precondition_failed(code: impl Into<String>) -> Self {
        Self::new(412, code)
    }
    pub fn unprocessable(code: impl Into<String>) -> Self {
        Self::new(422, code)
    }
    /// 422 `validation.failed` carrying field errors.
    pub fn validation(errors: Vec<FieldError>) -> Self {
        Self::new(422, "validation.failed").with_errors(errors)
    }
    pub fn too_many_requests(retry_after_secs: u64) -> Self {
        let mut e = Self::new(429, "rate_limited");
        e.retry_after_secs = Some(retry_after_secs);
        e
    }
    pub fn internal() -> Self {
        Self::new(500, "server.internal")
    }
    pub fn not_implemented() -> Self {
        Self::new(501, "server.not_implemented")
    }
    pub fn unavailable() -> Self {
        Self::new(503, "server.unavailable")
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.status, self.code)?;
        if let Some(d) = &self.detail {
            write!(f, ": {d}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

/// Database errors map to stable codes; the raw message is logged, never returned.
#[cfg(feature = "sqlx")]
impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        if let Some(db) = e.as_database_error() {
            let state = db.code().map(|c| c.to_string()).unwrap_or_default();
            match state.as_str() {
                "23505" => {
                    tracing::warn!(%state, message = %db.message(), "unique violation");
                    return Error::conflict("conflict.duplicate")
                        .detail("a record with the same unique value already exists");
                }
                "23503" => return Error::conflict("conflict.reference"),
                "23514" | "23502" | "22P02" | "22001" | "22003" | "22007" | "22023" => {
                    tracing::warn!(%state, message = %db.message(), "database rejected a value");
                    return Error::unprocessable("validation.db_constraint")
                        .detail("the database rejected a value (a rule or a limit of its type)");
                }
                "42501" => return Error::forbidden("authz.denied_by_database"),
                "40001" | "40P01" => return Error::conflict("conflict.retry"),
                _ => {}
            }
        }
        if matches!(e, sqlx::Error::RowNotFound) {
            return Error::not_found("not_found");
        }
        if matches!(e, sqlx::Error::PoolTimedOut) {
            return Error::unavailable();
        }
        tracing::error!(error = %e, "database error");
        Error::internal()
    }
}

/// Which door a call came through. Policies and audit rows record it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Door {
    Http,
    Mcp,
    Cli,
    Ai,
    Internal,
}

impl Door {
    pub fn as_str(self) -> &'static str {
        match self {
            Door::Http => "http",
            Door::Mcp => "mcp",
            Door::Cli => "cli",
            Door::Ai => "ai",
            Door::Internal => "internal",
        }
    }
}

/// A field of a client write that lost against a newer one (see `WriteStamp`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LostField {
    pub field: String,
    /// `lww_lost`, `record_deleted` or `record_archived`.
    pub reason: String,
    /// The clock that won, when there is one.
    pub winner_hlc: Option<String>,
    /// The value the client tried to write.
    pub value: Option<serde_json::Value>,
}

/// Marks a write as a replay of a client operation (local-first sync push). The store records the
/// change with the client's clock instead of the server's and remembers the operation id in the
/// same transaction, so a repeated push never applies twice.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WriteStamp {
    /// Client-chosen operation id.
    pub op_id: String,
    /// The client's hybrid logical clock for this operation.
    pub hlc: String,
    /// The id of the record a `create` must use (the client picked it).
    pub record_id: Option<Uuid>,
    /// Fields whose clock must be newer than the stored one; if one is not, the write is refused
    /// with `sync.stale` so the engine can judge again.
    pub guard: Vec<String>,
    /// Fields of the operation that were dropped before the write (they lost), stored as conflicts.
    pub lost: Vec<LostField>,
}

/// How the caller proved who they are. `System` (the default) is for the CLI and internal paths
/// that never came through a network credential.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialKind {
    /// A login session (cookie or session value as bearer).
    Session,
    /// An API token (`stn_...`), optionally pinned to one workspace.
    ApiToken,
    /// CLI, jobs and other in-process callers.
    #[default]
    System,
}

/// The verified caller. Built only by the auth layer (session, API token) or by the CLI for a
/// local operator; adapters never invent one.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Principal {
    pub user_id: Option<Uuid>,
    /// Active workspace (tenant), when the call is tenant-scoped.
    pub tenant_id: Option<Uuid>,
    /// Role keys in the active tenant: built-ins `owner`, `admin`, `member` plus app roles
    /// such as `crm.sales`.
    pub roles: Vec<String>,
    /// True for the local operator of a CLI run (`sotun ... --as-operator`): platform admin.
    pub operator: bool,
    /// Set when the credential is an API token pinned to one workspace: the kernel then refuses
    /// every other workspace and every global capability except `sotun.system.ping` and
    /// `sotun.me.whoami`.
    #[serde(default)]
    pub pinned_tenant: Option<Uuid>,
    /// What kind of credential this principal came from.
    #[serde(default)]
    pub credential: CredentialKind,
    /// Set for a read-only API token: the kernel then refuses every command.
    #[serde(default)]
    pub read_only: bool,
}

impl Principal {
    /// True for a login session (the only credential that can carry operator power).
    pub fn is_session(&self) -> bool {
        self.credential == CredentialKind::Session
    }
    pub fn anonymous() -> Self {
        Self::default()
    }
    pub fn has_role(&self, role: &str) -> bool {
        self.roles.iter().any(|r| r == role)
    }
    pub fn is_tenant_admin(&self) -> bool {
        self.operator || self.has_role("owner") || self.has_role("admin")
    }
    pub fn require_user(&self) -> Result<Uuid> {
        self.user_id.ok_or_else(Error::unauthorized)
    }
    pub fn require_tenant(&self) -> Result<Uuid> {
        self.tenant_id
            .ok_or_else(|| Error::bad_request("tenant.required"))
    }
}

/// Lower-case `snake_case` key used for apps, models, fields, roles: `^[a-z][a-z0-9_]{0,62}$`.
pub fn is_valid_key(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 63
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

/// Workspace slug: `^[a-z0-9][a-z0-9-]{1,47}$`.
pub fn is_valid_slug(s: &str) -> bool {
    let b = s.as_bytes();
    (2..=48).contains(&b.len())
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}
