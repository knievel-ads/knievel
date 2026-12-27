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
