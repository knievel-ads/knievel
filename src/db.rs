use sqlx::{PgPool, Postgres, Transaction};

pub async fn begin_bound<'p>(
    pool: &'p PgPool,
    org_id: &str,
    project_id: Option<&str>,
) -> Result<Transaction<'p, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('knievel.org_id', $1, true)")
        .bind(org_id)
        .execute(&mut *tx)
        .await?;
    if let Some(pid) = project_id {
        sqlx::query("SELECT set_config('knievel.project_id', $1, true)")
            .bind(pid)
            .execute(&mut *tx)
            .await?;
    }
    Ok(tx)
}

pub async fn begin_auth_lookup<'p>(
    pool: &'p PgPool,
    token_id: &str,
) -> Result<Transaction<'p, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('knievel.auth_lookup_id', $1, true)")
        .bind(token_id)
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

pub async fn rollback(tx: Transaction<'_, Postgres>) {
    if let Err(error) = tx.rollback().await {
        tracing::warn!(error = %error, "rollback failed; the connection rolls back when it is reused");
    }
}
