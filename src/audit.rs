use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};

use crate::auth::Principal;
use crate::error::DbError;

#[derive(Debug, thiserror::Error)]
pub enum AuditError {
    #[error("serializing audit payload")]
    Serialize(#[source] serde_json::Error),
    #[error(transparent)]
    Db(#[from] DbError),
}

pub async fn emit<S: Serialize>(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Principal,
    action: &str,
    resource_kind: &str,
    resource_id: &str,
    payload: Option<&S>,
) -> Result<(), AuditError> {
    let payload_hash = match payload {
        Some(body) => Some(hash_payload(resource_kind, resource_id, body)?),
        None => None,
    };
    sqlx::query(
        "INSERT INTO knievel.audit_log
            (org_id, project_id, actor, operation, payload_hash)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(&actor.org_id)
    .bind(actor.project_id.as_deref())
    .bind(&actor.actor_id)
    .bind(action)
    .bind(payload_hash)
    .execute(&mut **tx)
    .await
    .map_err(|e| DbError::during("audit_log insert", e))?;
    Ok(())
}

pub fn hash_payload<S: Serialize>(
    resource_kind: &str,
    resource_id: &str,
    payload: &S,
) -> Result<String, AuditError> {
    let body = serde_json::to_vec(payload).map_err(AuditError::Serialize)?;
    let mut h = Sha256::new();
    h.update(resource_kind.as_bytes());
    h.update(b"\0");
    h.update(resource_id.as_bytes());
    h.update(b"\0");
    h.update(&body);
    Ok(hex::encode(h.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize)]
    struct Body {
        a: u32,
    }

    #[test]
    fn hash_is_64_hex_chars() {
        let h = hash_payload("token", "tok_abc", &Body { a: 1 }).unwrap();
        assert_eq!(h.len(), 64);
        assert!(h.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn hash_distinguishes_kind() {
        let a = hash_payload("token", "id", &Body { a: 1 }).unwrap();
        let b = hash_payload("project", "id", &Body { a: 1 }).unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn hash_distinguishes_id() {
        let a = hash_payload("token", "tok_a", &Body { a: 1 }).unwrap();
        let b = hash_payload("token", "tok_b", &Body { a: 1 }).unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn hash_distinguishes_payload() {
        let a = hash_payload("token", "id", &Body { a: 1 }).unwrap();
        let b = hash_payload("token", "id", &Body { a: 2 }).unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn hash_is_deterministic() {
        let a = hash_payload("token", "id", &Body { a: 7 }).unwrap();
        let b = hash_payload("token", "id", &Body { a: 7 }).unwrap();
        assert_eq!(a, b);
    }
}
