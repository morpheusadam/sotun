//! The dev workspace: one known user and one workspace, created on first run so the web UI and
//! the API work without sign-up. The credentials are public on purpose, which is why `sotun dev`
//! only runs in dev mode and only on a loopback address (see `lib.rs`).

use sotun_types::{Error, Result};
use sqlx::PgPool;
use uuid::Uuid;

pub const EMAIL: &str = "dev@sotun.local";
pub const PASSWORD: &str = "sotun-dev-password";
pub const DISPLAY_NAME: &str = "Dev";
pub const SLUG: &str = "dev";
pub const WORKSPACE_NAME: &str = "Dev workspace";

#[derive(Debug, Clone, Copy)]
pub struct DevTenant {
    pub user_id: Uuid,
    pub tenant_id: Uuid,
}

fn seed_err(e: Error) -> Error {
    Error::new(500, "dev.seed_failed").detail(format!(
        "{}: {}",
        e.code,
        e.detail.unwrap_or_default()
    ))
}

/// Create the dev user and workspace if they are missing; reuse them if they exist.
pub async fn ensure(pool: &PgPool) -> Result<DevTenant> {
    let user = match sotun_auth::service::user_by_email(pool, EMAIL).await {
        Ok(u) => u,
        Err(e) if e.code == "auth.user_not_found" => {
            sotun_auth::service::signup(pool, EMAIL, PASSWORD, DISPLAY_NAME)
                .await
                .map_err(seed_err)?
        }
        Err(e) => return Err(seed_err(e)),
    };
    let mine = sotun_tenancy::service::my_tenants(pool, user.id)
        .await
        .map_err(seed_err)?;
    let tenant = match mine.into_iter().find(|(t, _)| t.slug == SLUG) {
        Some((t, _)) => t,
        None => sotun_tenancy::service::create_tenant(pool, user.id, SLUG, WORKSPACE_NAME, 0)
            .await
            .map_err(seed_err)?,
    };
    Ok(DevTenant {
        user_id: user.id,
        tenant_id: tenant.id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dev_login_satisfies_the_platform_rules() {
        assert!(sotun_auth::password::validate(PASSWORD).is_ok());
        assert!(sotun_types::is_valid_slug(SLUG));
    }
}
