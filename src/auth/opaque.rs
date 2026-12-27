use argon2::password_hash::{
    rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString,
};
use argon2::Argon2;

#[derive(Debug, thiserror::Error)]
pub enum OpaqueError {
    #[error("opaque token missing kvl_ prefix")]
    MissingPrefix,
    #[error("opaque token must be kvl_<env>_<scope>_<id>_<secret> with non-empty segments")]
    MissingSegment,
    #[error("opaque token scope must be 'org' or 'project', got '{0}'")]
    UnknownScope(String),
    #[error("argon2 hash failed: {0}")]
    Hash(argon2::password_hash::Error),
    #[error("invalid argon2 hash: {0}")]
    InvalidHash(argon2::password_hash::Error),
    #[error("opaque secret mismatch: {0}")]
    Mismatch(argon2::password_hash::Error),
}

const PREFIX: &str = "kvl_";
pub const ID_DB_PREFIX: &str = "tok_";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedOpaque<'a> {
    pub env: &'a str,
    pub scope: &'a str,
    pub id_short: &'a str,
    pub secret: &'a str,
}

impl ParsedOpaque<'_> {
    pub fn db_id(&self) -> String {
        format!("{}{}", ID_DB_PREFIX, self.id_short)
    }
}

pub fn parse(token: &str) -> Result<ParsedOpaque<'_>, OpaqueError> {
    let rest = token
        .strip_prefix(PREFIX)
        .ok_or(OpaqueError::MissingPrefix)?;

    // The secret may itself contain underscores, so the split stops at the fourth segment.
    let mut parts = rest.splitn(4, '_');
    let env = parts.next().unwrap_or("");
    let scope = parts.next().unwrap_or("");
    let id_short = parts.next().unwrap_or("");
    let secret = parts.next().unwrap_or("");

    if env.is_empty() || scope.is_empty() || id_short.is_empty() || secret.is_empty() {
        return Err(OpaqueError::MissingSegment);
    }
    if scope != "org" && scope != "project" {
        return Err(OpaqueError::UnknownScope(scope.to_string()));
    }
    Ok(ParsedOpaque {
        env,
        scope,
        id_short,
        secret,
    })
}

pub fn hash(secret: &str) -> Result<String, OpaqueError> {
    let salt = SaltString::generate(&mut OsRng);
    let argon = Argon2::default();
    let phc = argon
        .hash_password(secret.as_bytes(), &salt)
        .map_err(OpaqueError::Hash)?;
    Ok(phc.to_string())
}

pub fn verify(secret: &str, encoded: &str) -> Result<(), OpaqueError> {
    let parsed = PasswordHash::new(encoded).map_err(OpaqueError::InvalidHash)?;
    Argon2::default()
        .verify_password(secret.as_bytes(), &parsed)
        .map_err(OpaqueError::Mismatch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_happy_path() {
        let p = parse("kvl_prod_org_AbCd_8f2a9c").unwrap();
        assert_eq!(p.env, "prod");
        assert_eq!(p.scope, "org");
        assert_eq!(p.id_short, "AbCd");
        assert_eq!(p.secret, "8f2a9c");
        assert_eq!(p.db_id(), "tok_AbCd");
    }

    #[test]
    fn parse_secret_keeps_underscores() {
        let p = parse("kvl_dev_project_aB12_seg_with_underscores").unwrap();
        assert_eq!(p.secret, "seg_with_underscores");
    }

    #[test]
    fn parse_rejects_missing_prefix() {
        assert!(parse("tok_prod_org_AbCd_secret").is_err());
        assert!(parse("prod_org_AbCd_secret").is_err());
        assert!(parse("").is_err());
    }

    #[test]
    fn parse_rejects_short_token() {
        assert!(parse("kvl_prod_org_AbCd").is_err());
    }

    #[test]
    fn parse_rejects_empty_segment() {
        assert!(parse("kvl__org_AbCd_secret").is_err());
        assert!(parse("kvl_prod__AbCd_secret").is_err());
        assert!(parse("kvl_prod_org__secret").is_err());
    }

    #[test]
    fn parse_rejects_unknown_scope() {
        assert!(parse("kvl_prod_admin_AbCd_secret").is_err());
        assert!(parse("kvl_prod_orgs_AbCd_secret").is_err());
    }

    #[test]
    fn hash_verify_round_trip() {
        let h = hash("hunter2").unwrap();
        assert!(verify("hunter2", &h).is_ok());
        assert!(verify("hunter3", &h).is_err());
        assert!(verify("", &h).is_err());
    }

    #[test]
    fn verify_rejects_unparseable_hash() {
        assert!(verify("anything", "not-a-phc-hash").is_err());
    }

    #[test]
    fn hash_is_unique_per_call() {
        let a = hash("hunter2").unwrap();
        let b = hash("hunter2").unwrap();
        assert_ne!(a, b);
        assert!(verify("hunter2", &a).is_ok());
        assert!(verify("hunter2", &b).is_ok());
    }
}
