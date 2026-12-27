use crate::auth::Role;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenType {
    Opaque,
    Jwt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Org,
    Project,
}

#[derive(Debug, Clone)]
pub struct Principal {
    pub token_type: TokenType,
    pub scope: Scope,
    pub org_id: String,
    pub project_id: Option<String>,
    pub role: Role,
    pub actor_id: String,
}

impl Principal {
    pub fn has_role_at_least(&self, min: Role) -> bool {
        self.role >= min
    }
}
