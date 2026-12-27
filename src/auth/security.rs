use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use poem::Request;
use poem_openapi::auth::Bearer;
use poem_openapi::SecurityScheme;
use std::str::FromStr;

use crate::auth::{opaque, Principal, Role, Scope, TokenType};
use crate::db;
use crate::state::AppState;

#[derive(SecurityScheme)]
#[oai(ty = "bearer", checker = "verify_bearer")]
pub struct BearerAuth(pub Principal);

async fn verify_bearer(req: &Request, bearer: Bearer) -> Option<Principal> {
    let state = req.data::<AppState>()?;

    // An opaque token never contains a `.`, so this can't send one down the JWT path.
    if state.jwt_verifier.is_enabled() && looks_like_jwt(&bearer.token) {
        match state.jwt_verifier.verify(&bearer.token).await {
            Ok(principal) => return Some(principal),
            Err(err) => {
                // Rejections log at WARN because operators search for `bearer_rejected` to learn
                // why a client gets a 401.
                tracing::warn!(
                    bearer_rejected = ?err,
                    "JWT bearer verification failed"
                );
                return None;
            }
        }
    }

    let pool = state.db.as_ref()?;

    let parsed = opaque::parse(&bearer.token).ok()?;
    let db_id = parsed.db_id();

    let mut tx = db::begin_auth_lookup(pool, &db_id)
        .await
        .map_err(log_lookup_failure)
        .ok()?;

    let row: Option<(String, Option<String>, String, String, String)> = sqlx::query_as(
        "SELECT org_id, project_id, scope, role, secret_hash
         FROM knievel.api_tokens
         WHERE id = $1
           AND revoked_at IS NULL
           AND (expires_at IS NULL OR expires_at > now())",
    )
    .bind(&db_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(log_lookup_failure)
    .ok()?;
    let (org_id, project_id, scope, role, secret_hash) = row?;

    opaque::verify(parsed.secret, &secret_hash).ok()?;

    let scope = match scope.as_str() {
        "org" => Scope::Org,
        "project" => Scope::Project,
        _ => return None,
    };
    let role = Role::from_str(&role).ok()?;

    Some(Principal {
        token_type: TokenType::Opaque,
        scope,
        org_id,
        project_id,
        role,
        actor_id: db_id,
    })
}

fn looks_like_jwt(token: &str) -> bool {
    let parts: Vec<&str> = token.splitn(3, '.').collect();
    if parts.len() != 3 {
        return false;
    }
    let Ok(header_bytes) = URL_SAFE_NO_PAD.decode(parts[0]) else {
        return false;
    };
    let Ok(header) = serde_json::from_slice::<serde_json::Value>(&header_bytes) else {
        return false;
    };
    header.get("alg").and_then(|v| v.as_str()).is_some()
}

fn log_lookup_failure(error: sqlx::Error) {
    tracing::error!(error = %error, "token lookup failed; refusing the bearer");
}
