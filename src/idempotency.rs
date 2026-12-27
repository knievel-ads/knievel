use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};

pub const HEADER: &str = "Idempotency-Key";

#[derive(Debug, Clone, Copy)]
pub struct RequestKey<'a> {
    pub org_id: &'a str,
    pub project_id: Option<&'a str>,
    pub key: &'a str,
    pub route: &'a str,
    pub body_hash: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckResult {
    Fresh,
    Replay { status: u16, body: Vec<u8> },
    Conflict,
}

pub fn body_hash<T: Serialize>(body: &T) -> Result<String, serde_json::Error> {
    let canonical = serde_json::to_vec(body)?;
    let digest = Sha256::digest(&canonical);
    Ok(hex::encode(digest))
}

pub async fn check(
    tx: &mut Transaction<'_, Postgres>,
    request: &RequestKey<'_>,
) -> Result<CheckResult, sqlx::Error> {
    let row: Option<(String, i32, Vec<u8>)> = sqlx::query_as(
        "SELECT body_hash, response_status, response_body
         FROM knievel.idempotency_keys
         WHERE org_id = $1
           AND coalesce(project_id, '') = coalesce($2, '')
           AND key = $3
           AND route = $4
           AND expires_at > now()",
    )
    .bind(request.org_id)
    .bind(request.project_id)
    .bind(request.key)
    .bind(request.route)
    .fetch_optional(&mut **tx)
    .await?;

    match row {
        None => Ok(CheckResult::Fresh),
        Some((stored_hash, status, body)) => {
            if stored_hash == request.body_hash {
                Ok(CheckResult::Replay {
                    status: status as u16,
                    body,
                })
            } else {
                Ok(CheckResult::Conflict)
            }
        }
    }
}

pub async fn store(
    tx: &mut Transaction<'_, Postgres>,
    request: &RequestKey<'_>,
    status: u16,
    body: &[u8],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO knievel.idempotency_keys
            (org_id, project_id, key, route, body_hash,
             response_status, response_body)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT DO NOTHING",
    )
    .bind(request.org_id)
    .bind(request.project_id)
    .bind(request.key)
    .bind(request.route)
    .bind(request.body_hash)
    .bind(status as i32)
    .bind(body)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Serialize;

    #[derive(Serialize)]
    struct Body {
        a: u32,
        b: String,
    }

    #[test]
    fn body_hash_is_stable_across_whitespace() {
        let h1 = body_hash(&serde_json::json!({"a": 1, "b": "x"})).unwrap();
        let raw_with_spaces = "{ \"a\":1 , \"b\":\"x\" }";
        let parsed: serde_json::Value = serde_json::from_str(raw_with_spaces).unwrap();
        let h2 = body_hash(&parsed).unwrap();
        assert_eq!(h1, h2);
    }

    #[test]
    fn body_hash_is_64_hex_chars() {
        let h = body_hash(&serde_json::json!({})).unwrap();
        assert_eq!(h.len(), 64);
        assert!(h.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn body_hash_distinguishes_different_bodies() {
        let h1 = body_hash(&Body {
            a: 1,
            b: "x".into(),
        })
        .unwrap();
        let h2 = body_hash(&Body {
            a: 2,
            b: "x".into(),
        })
        .unwrap();
        assert_ne!(h1, h2);
    }

    #[test]
    fn empty_object_hashes_consistently() {
        let h1 = body_hash(&serde_json::json!({})).unwrap();
        let h2 = body_hash(&serde_json::json!({})).unwrap();
        assert_eq!(h1, h2);
    }
}
