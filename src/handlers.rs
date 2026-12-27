use sqlx::{PgPool, Postgres, Transaction};

use crate::auth::{Principal, Role, Scope};
use crate::db;

#[derive(Debug, Clone, Copy)]
pub enum AuthzError {
    WrongTenant,
    WrongProject,
    RoleInsufficient,
    Internal,
}

impl AuthzError {
    pub fn code(self) -> &'static str {
        match self {
            AuthzError::WrongTenant => "wrong_tenant",
            AuthzError::WrongProject => "wrong_project",
            AuthzError::RoleInsufficient => "role_insufficient",
            AuthzError::Internal => "internal_error",
        }
    }
    pub fn message(self) -> &'static str {
        match self {
            AuthzError::WrongTenant => "project does not belong to the principal's org",
            AuthzError::WrongProject => "project-scoped token cannot address a different project",
            AuthzError::RoleInsufficient => "principal's role is below the endpoint minimum",
            AuthzError::Internal => "internal authorization error",
        }
    }
}

pub async fn open_project_tx<'p>(
    pool: &'p PgPool,
    principal: &Principal,
    path_project_id: &str,
    min_role: Role,
) -> Result<Transaction<'p, Postgres>, AuthzError> {
    if !principal.has_role_at_least(min_role) {
        return Err(AuthzError::RoleInsufficient);
    }
    if matches!(principal.scope, Scope::Project) {
        let pid = principal.project_id.as_deref().unwrap_or("");
        if pid != path_project_id {
            return Err(AuthzError::WrongProject);
        }
    }
    // The projects policy also matches a row by its own bound id, so binding `knievel.project_id`
    // before this check would let a foreign project pass it.
    let mut tx = db::begin_bound(pool, &principal.org_id, None)
        .await
        .map_err(authorization_query_failed)?;
    let row: Option<(String,)> = sqlx::query_as("SELECT id FROM knievel.projects WHERE id = $1")
        .bind(path_project_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(authorization_query_failed)?;
    if row.is_none() {
        return Err(AuthzError::WrongTenant);
    }
    sqlx::query("SELECT set_config('knievel.project_id', $1, true)")
        .bind(path_project_id)
        .execute(&mut *tx)
        .await
        .map_err(authorization_query_failed)?;
    Ok(tx)
}

pub async fn open_org_tx<'p>(
    pool: &'p PgPool,
    principal: &Principal,
    path_org_id: &str,
    min_role: Role,
) -> Result<Transaction<'p, Postgres>, AuthzError> {
    if principal.org_id != path_org_id {
        return Err(AuthzError::WrongTenant);
    }
    if matches!(principal.scope, Scope::Project) {
        return Err(AuthzError::WrongProject);
    }
    if !principal.has_role_at_least(min_role) {
        return Err(AuthzError::RoleInsufficient);
    }
    let tx = db::begin_bound(pool, &principal.org_id, None)
        .await
        .map_err(authorization_query_failed)?;
    Ok(tx)
}

fn authorization_query_failed(error: sqlx::Error) -> AuthzError {
    tracing::error!(error = %error, "authorization query failed");
    AuthzError::Internal
}
