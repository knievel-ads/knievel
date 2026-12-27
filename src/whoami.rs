use poem_openapi::{payload::Json, ApiResponse, Object, OpenApi};

use crate::api_tags::ApiTags;
use crate::auth::security::BearerAuth;
use crate::auth::{Scope, TokenType};

pub struct WhoamiApi;

#[derive(Object)]
pub struct WhoamiResponse {
    /// `org` or `project`.
    pub scope: String,
    pub org_id: String,
    /// Present only when `scope == "project"`.
    pub project_id: Option<String>,
    /// One of `org-owner`, `org-admin`, `admin`, `editor`, `reader`.
    pub role: String,
    /// `opaque` for `kvl_*` bearers; `jwt` for OIDC bearers.
    pub token_type: String,
    /// Opaque actor identifier; matches `audit_log.actor`.
    pub actor_id: String,
}

#[derive(ApiResponse)]
pub enum WhoamiResp {
    #[oai(status = 200)]
    Ok(Json<WhoamiResponse>),
}

#[OpenApi(tag = "ApiTags::Auth")]
impl WhoamiApi {
    #[oai(path = "/v1/whoami", method = "get", operation_id = "whoami")]
    async fn whoami(&self, auth: BearerAuth) -> WhoamiResp {
        let p = auth.0;
        WhoamiResp::Ok(Json(WhoamiResponse {
            scope: match p.scope {
                Scope::Org => "org".into(),
                Scope::Project => "project".into(),
            },
            org_id: p.org_id,
            project_id: p.project_id,
            role: p.role.as_str().into(),
            token_type: match p.token_type {
                TokenType::Opaque => "opaque".into(),
                TokenType::Jwt => "jwt".into(),
            },
            actor_id: p.actor_id,
        }))
    }
}
