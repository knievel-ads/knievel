use poem_openapi::Object;
use sqlx::{Postgres, Transaction};

/// One per-row failure within a `:batchUpsert`. `index` is the
/// position of the offending row in the request array (0-based).
/// `code` is one of: `fk_not_found`, `external_id_conflict`,
/// `validation_failed`, `unique_violation`, `if_match_mismatch`.
#[derive(Object, Clone, serde::Serialize, serde::Deserialize)]
pub struct BatchErrorDetail {
    pub index: i32,
    pub field: Option<String>,
    pub code: String,
    pub message: String,
}

/// Body of a `batch_partial_failure` envelope. Mirrors
/// `API.md` "Write contract" exactly so a future code-gen
/// consumer can deserialize this in any language.
#[derive(Object, Clone, serde::Serialize, serde::Deserialize)]
pub struct BatchErrorBody {
    pub code: String,
    pub message: String,
    pub details: Vec<BatchErrorDetail>,
}

#[derive(Object, Clone, serde::Serialize, serde::Deserialize)]
pub struct BatchErrorEnvelope {
    pub error: BatchErrorBody,
}

impl BatchErrorEnvelope {
    pub fn partial_failure(total: usize, details: Vec<BatchErrorDetail>) -> Self {
        let n = details.len();
        Self {
            error: BatchErrorBody {
                code: "batch_partial_failure".into(),
                message: format!("{n} of {total} rows failed validation"),
                details,
            },
        }
    }
}

pub async fn run_batch_with_savepoints<R, T, F>(
    tx: &mut Transaction<'_, Postgres>,
    rows: &[R],
    mut per_row: F,
) -> Vec<Result<T, sqlx::Error>>
where
    F: AsyncFnMut(&mut Transaction<'_, Postgres>, usize, &R) -> Result<T, sqlx::Error>,
{
    let mut out: Vec<Result<T, sqlx::Error>> = Vec::with_capacity(rows.len());
    for (idx, row) in rows.iter().enumerate() {
        let sp = format!("knievel_batch_row_{idx}");
        if let Err(e) = sqlx::query(&format!("SAVEPOINT {sp}"))
            .execute(&mut **tx)
            .await
        {
            out.push(Err(e));
            continue;
        }

        let row_result = per_row(tx, idx, row).await;

        match &row_result {
            Ok(_) => {
                if let Err(e) = sqlx::query(&format!("RELEASE SAVEPOINT {sp}"))
                    .execute(&mut **tx)
                    .await
                {
                    out.push(Err(e));
                    continue;
                }
            }
            Err(_) => {
                // Postgres refuses every later statement in a failed transaction until it rolls
                // back to the savepoint.
                if let Err(e) = sqlx::query(&format!("ROLLBACK TO SAVEPOINT {sp}"))
                    .execute(&mut **tx)
                    .await
                {
                    out.push(Err(e));
                    continue;
                }
                if let Err(e) = sqlx::query(&format!("RELEASE SAVEPOINT {sp}"))
                    .execute(&mut **tx)
                    .await
                {
                    out.push(Err(e));
                    continue;
                }
            }
        }
        out.push(row_result);
    }
    out
}
