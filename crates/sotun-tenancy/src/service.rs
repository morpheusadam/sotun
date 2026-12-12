use std::collections::HashMap;

use axum::extract::{FromRef, FromRequestParts, Path};
use axum::http::request::Parts;
use serde::Serialize;
use sotun_auth::AuthUser;
use sotun_core::ApiError;
use sotun_types::{Error, FieldError, Principal, Result, is_valid_slug};
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
pub struct Tenant {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Tenant {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("id")?,
            slug: row.try_get("slug")?,
            name: row.try_get("name")?,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Member {
    pub user_id: Uuid,
    pub email: String,
    pub display_name: String,
    pub roles: Vec<String>,
    /// `false` when the workspace has switched this member off.
    pub active: bool,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Member {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            user_id: row.try_get("user_id")?,
            email: row.try_get("email")?,
            display_name: row.try_get("display_name")?,
            roles: row.try_get("roles")?,
            active: row.try_get("active")?,
        })
    }
}

pub const BUILTIN_ROLES: &[&str] = &["owner", "admin", "member"];

/// Request context for `/api/v1/t/{slug}/...` routes.
#[derive(Debug, Clone)]
pub struct TenantCtx {
    pub tenant: Tenant,
    pub principal: Principal,
    pub auth: AuthUser,
}

impl TenantCtx {
    pub fn require_admin(&self) -> Result<()> {
        if self.principal.is_tenant_admin() {
            Ok(())
        } else {
            Err(Error::forbidden("tenant.admin_required"))
        }
    }
}

/// Resolve a tenant by slug for a user; `None` when it does not exist or the user is no member.
/// Memberships found are cached for a few seconds under the rules of `sotun_auth::cache`
/// (emptied on every workspace or membership change).
pub async fn resolve(
    pool: &PgPool,
    user_id: Uuid,
    slug: &str,
) -> Result<Option<(Tenant, Vec<String>)>> {
    let cache = sotun_auth::cache::for_pool(pool);
    if let Some((id, slug, name, roles)) = cache.as_ref().and_then(|c| c.get_tenant(user_id, slug))
    {
        return Ok(Some((Tenant { id, slug, name }, roles)));
    }
    let generation = cache.as_ref().map(|c| c.generation());
    let row = resolve_db(pool, user_id, slug).await?;
    if let (Some(c), Some(g), Some((t, roles))) = (&cache, generation, &row) {
        c.put_tenant(
            g,
            user_id,
            slug,
            (t.id, t.slug.clone(), t.name.clone(), roles.clone()),
        );
    }
    Ok(row)
}

async fn resolve_db(
    pool: &PgPool,
    user_id: Uuid,
    slug: &str,
) -> Result<Option<(Tenant, Vec<String>)>> {
    let mut tx = sotun_db::begin_scoped(pool, Some(user_id), None).await?;
    let row: Option<(Uuid, String, String, Vec<String>)> = sqlx::query_as(
        "select t.id, t.slug, t.name, m.roles from sotun.tenants t
         join sotun.memberships m on m.tenant_id = t.id and m.user_id = sotun.uid() and m.disabled_at is null
         where t.slug = $1",
    )
    .bind(slug)
    .fetch_optional(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(row.map(|(id, slug, name, roles)| (Tenant { id, slug, name }, roles)))
}

impl<S> FromRequestParts<S> for TenantCtx
where
    S: Send + Sync,
    PgPool: FromRef<S>,
{
    type Rejection = ApiError;
    async fn from_request_parts(
        parts: &mut Parts,
        state: &S,
    ) -> std::result::Result<Self, Self::Rejection> {
        let auth = AuthUser::from_request_parts(parts, state).await?;
        let Path(params) = Path::<HashMap<String, String>>::from_request_parts(parts, state)
            .await
            .map_err(|_| Error::bad_request("tenant.slug_missing"))?;
        let slug = params
            .get("slug")
            .ok_or_else(|| Error::bad_request("tenant.slug_missing"))?;
        let pool = PgPool::from_ref(state);
        let (tenant, roles) = resolve(&pool, auth.user.id, slug)
            .await?
            .ok_or_else(|| Error::not_found("tenant.not_found"))?;
        if let Some(pin) = auth.token_tenant
            && pin != tenant.id
        {
            return Err(Error::forbidden("auth.token_tenant_mismatch").into());
        }
        let principal = Principal {
            tenant_id: Some(tenant.id),
            roles,
            ..auth.principal()
        };
        Ok(TenantCtx {
            tenant,
            principal,
            auth,
        })
    }
}

/// Create a workspace; the creator becomes `owner`. `max_owned` (0 = unlimited) caps how many
/// workspaces one user may own: every workspace creates a schema and tables, so unbounded
/// creation is a cheap way to fill the database.
pub async fn create_tenant(
    pool: &PgPool,
    user_id: Uuid,
    slug: &str,
    name: &str,
    max_owned: u32,
) -> Result<Tenant> {
    let slug = slug.trim().to_lowercase();
    let mut errs = vec![];
    if !is_valid_slug(&slug) {
        errs.push(
            FieldError::new("/slug", "tenant.invalid_slug", "2-48 chars: a-z, 0-9, '-'")
                .hint("e.g. `acme-ltd`"),
        );
    }
    if name.trim().is_empty() {
        errs.push(FieldError::new(
            "/name",
            "tenant.name_required",
            "name is required",
        ));
    }
    if !errs.is_empty() {
        return Err(Error::validation(errs));
    }
    let id = Uuid::now_v7();
    let mut tx = sotun_db::begin_scoped(pool, Some(user_id), Some(id)).await?;
    if max_owned > 0 {
        // Serialise concurrent creates of the same user so the count cannot be raced past the cap.
        sqlx::query("select pg_advisory_xact_lock(hashtextextended('sotun.tenants:' || sotun.uid()::text, 0))")
            .execute(tx.conn())
            .await?;
        let (owned,): (i64,) = sqlx::query_as(
            "select count(*) from sotun.memberships where user_id = sotun.uid() and 'owner' = any(roles)",
        )
        .fetch_one(tx.conn())
        .await?;
        if owned >= i64::from(max_owned) {
            return Err(Error::forbidden("tenant.quota_exceeded").detail(format!(
                "you already own {owned} workspaces (limit {max_owned})"
            )));
        }
    }
    let t = sqlx::query_as::<_, Tenant>(
        "insert into sotun.tenants (id, slug, name, created_by) values ($1, $2, $3, sotun.uid()) returning id, slug, name",
    )
    .bind(id)
    .bind(&slug)
    .bind(name.trim())
    .fetch_one(tx.conn())
    .await
    .map_err(|e| {
        let e = Error::from(e);
        if e.code == "conflict.duplicate" { Error::conflict("tenant.slug_taken") } else { e }
    })?;
    sqlx::query("insert into sotun.memberships (tenant_id, user_id, roles) values ($1, sotun.uid(), '{owner}')")
        .bind(id)
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(t)
}

pub async fn my_tenants(pool: &PgPool, user_id: Uuid) -> Result<Vec<(Tenant, Vec<String>)>> {
    let mut tx = sotun_db::begin_scoped(pool, Some(user_id), None).await?;
    let rows: Vec<(Uuid, String, String, Vec<String>)> = sqlx::query_as(
        "select t.id, t.slug, t.name, m.roles from sotun.memberships m join sotun.tenants t on t.id = m.tenant_id
         where m.user_id = sotun.uid() and m.disabled_at is null order by t.name",
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|(id, slug, name, roles)| (Tenant { id, slug, name }, roles))
        .collect())
}

pub async fn members(pool: &PgPool, p: &Principal) -> Result<Vec<Member>> {
    let mut tx = sotun_db::begin(pool, p).await?;
    let rows = sqlx::query_as::<_, Member>(
        "select m.user_id, u.email, u.display_name, m.roles, m.disabled_at is null as active from sotun.memberships m join sotun.users u on u.id = m.user_id
         where m.tenant_id = sotun.tid() order by u.email",
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(rows)
}

fn check_roles(roles: &[String]) -> Result<()> {
    let bad: Vec<FieldError> = roles
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            !(BUILTIN_ROLES.contains(&r.as_str())
                || r.split('.').all(sotun_types::is_valid_key) && r.contains('.'))
        })
        .map(|(i, r)| {
            FieldError::new(
                format!("/roles/{i}"),
                "tenant.invalid_role",
                format!("`{r}` is not a role"),
            )
            .hint("owner, admin, member or <app>.<role>")
        })
        .collect();
    if roles.is_empty() || !bad.is_empty() {
        Err(Error::validation(bad))
    } else {
        Ok(())
    }
}

/// Only an owner (or the platform operator) may hand out, take away or touch the `owner` role.
fn can_manage_owners(p: &Principal) -> bool {
    p.has_role("owner") || p.operator
}

/// Is `user_id` an owner of the current workspace? (Run inside the request transaction.)
async fn is_owner(tx: &mut sotun_db::Tx, user_id: Uuid) -> Result<bool> {
    let row: Option<(bool,)> = sqlx::query_as(
        "select 'owner' = any(roles) from sotun.memberships where tenant_id = sotun.tid() and user_id = $1",
    )
    .bind(user_id)
    .fetch_optional(tx.conn())
    .await?;
    Ok(row.is_some_and(|r| r.0))
}

pub async fn set_roles(
    pool: &PgPool,
    p: &Principal,
    user_id: Uuid,
    roles: Vec<String>,
) -> Result<()> {
    check_roles(&roles)?;
    let grants_owner = roles.iter().any(|r| r == "owner");
    if grants_owner && !can_manage_owners(p) {
        return Err(Error::forbidden("tenant.owner_required"));
    }
    let mut tx = sotun_db::begin(pool, p).await?;
    if !can_manage_owners(p) && is_owner(&mut tx, user_id).await? {
        // An admin must not demote or rewrite an owner.
        return Err(Error::forbidden("tenant.owner_required"));
    }
    let n = sqlx::query(
        "update sotun.memberships set roles = $2 where tenant_id = sotun.tid() and user_id = $1",
    )
    .bind(user_id)
    .bind(&roles)
    .execute(tx.conn())
    .await?
    .rows_affected();
    ensure_owner_left(&mut tx).await?;
    tx.commit().await?;
    sotun_auth::cache::invalidate(pool);
    if n == 0 {
        Err(Error::not_found("tenant.member_not_found"))
    } else {
        Ok(())
    }
}

pub async fn remove_member(pool: &PgPool, p: &Principal, user_id: Uuid) -> Result<()> {
    let mut tx = sotun_db::begin(pool, p).await?;
    if Some(user_id) != p.user_id && !can_manage_owners(p) && is_owner(&mut tx, user_id).await? {
        return Err(Error::forbidden("tenant.owner_required"));
    }
    sqlx::query("delete from sotun.memberships where tenant_id = sotun.tid() and user_id = $1")
        .bind(user_id)
        .execute(tx.conn())
        .await?;
    ensure_owner_left(&mut tx).await?;
    tx.commit().await?;
    sotun_auth::cache::invalidate(pool);
    Ok(())
}

/// An admin sets a new password for a member. Refused for oneself (use the password change), for
/// an owner (unless the caller manages owners) and for a person who also belongs to another
/// workspace: the account is shared, so another workspace's admin must not take it over.
pub async fn reset_member_password(
    pool: &PgPool,
    p: &Principal,
    user_id: Uuid,
    new: &str,
) -> Result<()> {
    if Some(user_id) == p.user_id {
        return Err(Error::conflict("tenant.use_password_change"));
    }
    let tenant = p
        .tenant_id
        .ok_or_else(|| Error::forbidden("tenant.required"))?;
    let mut tx = sotun_db::begin(pool, p).await?;
    if !can_manage_owners(p) && is_owner(&mut tx, user_id).await? {
        return Err(Error::forbidden("tenant.owner_required"));
    }
    let member: Option<(Uuid,)> = sqlx::query_as(
        "select user_id from sotun.memberships where tenant_id = sotun.tid() and user_id = $1",
    )
    .bind(user_id)
    .fetch_optional(tx.conn())
    .await?;
    tx.commit().await?;
    if member.is_none() {
        return Err(Error::not_found("tenant.member_not_found"));
    }
    let others: i64 = sqlx::query_scalar("select sotun.other_memberships($1, $2)")
        .bind(user_id)
        .bind(tenant)
        .fetch_one(pool)
        .await?;
    if others > 0 {
        return Err(Error::forbidden("tenant.shared_account"));
    }
    sotun_auth::service::set_password(pool, user_id, new).await
}

/// Switch a member off (or back on) without removing them. Nobody can switch themselves off, only
/// an owner touches an owner, and the last active owner stays on.
pub async fn set_active(pool: &PgPool, p: &Principal, user_id: Uuid, active: bool) -> Result<()> {
    if !active && Some(user_id) == p.user_id {
        return Err(Error::conflict("tenant.cannot_disable_self")
            .detail("ask another admin to switch your access off"));
    }
    let mut tx = sotun_db::begin(pool, p).await?;
    if !can_manage_owners(p) && is_owner(&mut tx, user_id).await? {
        return Err(Error::forbidden("tenant.owner_required"));
    }
    let n = sqlx::query(
        "update sotun.memberships set disabled_at = case when $2 then null else coalesce(disabled_at, now()) end
         where tenant_id = sotun.tid() and user_id = $1",
    )
    .bind(user_id)
    .bind(active)
    .execute(tx.conn())
    .await?
    .rows_affected();
    if n == 0 {
        return Err(Error::not_found("tenant.member_not_found"));
    }
    ensure_owner_left(&mut tx).await?;
    tx.commit().await?;
    sotun_auth::cache::invalidate(pool);
    Ok(())
}

async fn ensure_owner_left(tx: &mut sotun_db::Tx) -> Result<()> {
    let (n,): (i64,) = sqlx::query_as("select count(*) from sotun.memberships where tenant_id = sotun.tid() and 'owner' = any(roles) and disabled_at is null")
        .fetch_one(tx.conn())
        .await?;
    if n == 0 {
        Err(Error::conflict("tenant.last_owner").detail("a workspace needs at least one owner"))
    } else {
        Ok(())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Create an invite; returns the clear token (shown once, sent by the inviter).
pub async fn invite(
    pool: &PgPool,
    p: &Principal,
    email: &str,
    roles: Vec<String>,
) -> Result<(Uuid, String)> {
    check_roles(&roles)?;
    if roles.iter().any(|r| r == "owner") && !can_manage_owners(p) {
        return Err(Error::forbidden("tenant.owner_required"));
    }
    let (clear, hash) = sotun_core::secret::new_secret();
    let id = Uuid::now_v7();
    let mut tx = sotun_db::begin(pool, p).await?;
    sqlx::query(
        "insert into sotun.invites (id, tenant_id, email, roles, token_hash, invited_by, expires_at)
         values ($1, sotun.tid(), $2, $3, $4, sotun.uid(), $5)",
    )
    .bind(id)
    .bind(email.trim().to_lowercase())
    .bind(&roles)
    .bind(&hash[..])
    .bind(OffsetDateTime::now_utc() + Duration::days(7))
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    Ok((id, clear))
}

/// Accept an invite as the signed-in user; returns the tenant. Someone who is already a member
/// keeps their roles: an invite can add a member, never rewrite (promote or demote) one.
pub async fn accept_invite(pool: &PgPool, user_id: Uuid, token: &str) -> Result<Tenant> {
    let hash = sotun_core::secret::hash_secret(token)
        .ok_or_else(|| Error::bad_request("invite.invalid"))?;
    let mut tx = sotun_db::begin_scoped(pool, Some(user_id), None).await?;
    tx.set_local("sotun.invite_hash", &hex(&hash)).await?;
    let (inv_id, tenant_id, roles, invited): (Uuid, Uuid, Vec<String>, String) = sqlx::query_as(
        "select id, tenant_id, roles, email from sotun.invites where token_hash = $1 and accepted_at is null and expires_at > now()",
    )
    .bind(&hash[..])
    .fetch_optional(tx.conn())
    .await?
    .ok_or_else(|| Error::bad_request("invite.invalid"))?;
    // An invite is for one email address: whoever holds the token is not enough (it can leak
    // through a mail forward, a chat or a log). Checked before anything is consumed.
    let (me,): (String,) = sqlx::query_as("select email from sotun.users where id = $1")
        .bind(user_id)
        .fetch_one(tx.conn())
        .await?;
    if me.trim().to_lowercase() != invited.trim().to_lowercase() {
        return Err(Error::forbidden("tenancy.invite_email_mismatch")
            .detail("this invite was sent to a different email address"));
    }
    tx.scope_tenant(tenant_id).await?;
    sqlx::query(
        "insert into sotun.memberships (tenant_id, user_id, roles) values (sotun.tid(), sotun.uid(), $1)
         on conflict (tenant_id, user_id) do nothing",
    )
    .bind(&roles)
    .execute(tx.conn())
    .await?;
    sqlx::query("update sotun.invites set accepted_at = now() where id = $1")
        .bind(inv_id)
        .execute(tx.conn())
        .await?;
    let t = sqlx::query_as::<_, Tenant>(
        "select id, slug, name from sotun.tenants where id = sotun.tid()",
    )
    .fetch_one(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(t)
}

// ---------------------------------------------------------------- anonymous door (G11)

fn public_set() -> &'static std::sync::RwLock<std::collections::HashSet<String>> {
    static SET: std::sync::OnceLock<std::sync::RwLock<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    SET.get_or_init(|| {
        let from_env = std::env::var("SOTUN_PUBLIC_TENANTS").unwrap_or_default();
        std::sync::RwLock::new(parse_public(&from_env))
    })
}

fn parse_public(s: &str) -> std::collections::HashSet<String> {
    s.split(",")
        .map(|x| x.trim().to_lowercase())
        .filter(|x| !x.is_empty())
        .collect()
}

/// Replace the list of workspaces that accept anonymous callers on the REST door (comma
/// separated slugs; the server reads `SOTUN_PUBLIC_TENANTS` at first use). Off by default.
pub fn set_public_tenants(slugs: &str) {
    if let Ok(mut g) = public_set().write() {
        *g = parse_public(slugs);
    }
}

fn is_public(slug: &str) -> bool {
    public_set()
        .read()
        .map(|g| g.contains(&slug.to_lowercase()))
        .unwrap_or(false)
}

/// Like [`TenantCtx`] but, for workspaces listed as public, also accepts a request with NO
/// credential: the principal then has no user and no roles, so only policies that permit
/// `anyone` pass. A credential that is sent but wrong is still 401. Used by the REST door only.
#[derive(Debug, Clone)]
pub struct OptTenantCtx {
    pub tenant: Tenant,
    pub principal: Principal,
    pub session: Option<String>,
    pub anonymous: bool,
}

impl<S> FromRequestParts<S> for OptTenantCtx
where
    S: Send + Sync,
    PgPool: FromRef<S>,
{
    type Rejection = ApiError;
    async fn from_request_parts(
        parts: &mut Parts,
        state: &S,
    ) -> std::result::Result<Self, Self::Rejection> {
        let maybe = sotun_auth::MaybeUser::from_request_parts(parts, state).await?;
        if let Some(u) = maybe.0 {
            parts.extensions.insert(u);
            let t = TenantCtx::from_request_parts(parts, state).await?;
            return Ok(Self {
                session: t.auth.session.clone(),
                tenant: t.tenant,
                principal: t.principal,
                anonymous: false,
            });
        }
        let Path(params) = Path::<HashMap<String, String>>::from_request_parts(parts, state)
            .await
            .map_err(|_| Error::bad_request("tenant.slug_missing"))?;
        let slug = params
            .get("slug")
            .ok_or_else(|| Error::bad_request("tenant.slug_missing"))?;
        if !is_public(slug) {
            return Err(Error::unauthorized().into());
        }
        let pool = PgPool::from_ref(state);
        let row: Option<(Uuid, String, String)> =
            sqlx::query_as("select id, slug, name from sotun.public_tenant($1)")
                .bind(slug.to_lowercase())
                .fetch_optional(&pool)
                .await
                .map_err(Error::from)?;
        let (id, slug, name) = row.ok_or_else(|| Error::not_found("tenant.not_found"))?;
        Ok(Self {
            principal: Principal {
                user_id: None,
                tenant_id: Some(id),
                roles: vec![],
                operator: false,
                pinned_tenant: None,
                credential: sotun_types::CredentialKind::Session,
            },
            tenant: Tenant { id, slug, name },
            session: None,
            anonymous: true,
        })
    }
}
