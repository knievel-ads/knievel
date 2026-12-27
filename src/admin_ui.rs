use poem::handler;
use poem::web::{Data, Json};
use serde::{Deserialize, Serialize};

use crate::state::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminUiConfigResponse {
    pub oidc: AdminUiOidcResponse,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminUiOidcResponse {
    pub issuer: String,
    pub client_id: String,
    pub scopes: Vec<String>,
    pub require_oidc: bool,
}

#[handler]
pub async fn config_json(state: Data<&AppState>) -> Json<AdminUiConfigResponse> {
    let cfg = &state.0.admin_ui;
    Json(AdminUiConfigResponse {
        oidc: AdminUiOidcResponse {
            issuer: cfg.oidc.issuer.clone().unwrap_or_default(),
            client_id: cfg.oidc.client_id.clone().unwrap_or_default(),
            scopes: cfg.oidc.scopes.clone(),
            require_oidc: cfg.oidc.require_oidc,
        },
    })
}
