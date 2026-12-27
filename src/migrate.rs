use sqlx::migrate::Migrator;
use sqlx::PgPool;

use crate::error::DbError;

#[derive(Debug, thiserror::Error)]
pub enum MigrateError {
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("applying embedded migrations")]
    Apply(#[source] sqlx::migrate::MigrateError),
}

pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

pub async fn run(pool: &PgPool) -> Result<(), MigrateError> {
    // Postgres checks the CREATE privilege before `IF NOT EXISTS`, and on Aurora the app role doesn't
    // have it, so the schema and the extension are looked up first.
    let schema_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = 'knievel')")
            .fetch_one(pool)
            .await
            .map_err(|e| DbError::during("checking knievel schema existence", e))?;
    if !schema_exists {
        sqlx::query("CREATE SCHEMA knievel")
            .execute(pool)
            .await
            .map_err(|e| DbError::during("creating knievel schema", e))?;
    }

    let pgcrypto_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'pgcrypto')")
            .fetch_one(pool)
            .await
            .map_err(|e| DbError::during("checking pgcrypto extension existence", e))?;
    if !pgcrypto_exists {
        sqlx::query("CREATE EXTENSION pgcrypto")
            .execute(pool)
            .await
            .map_err(|e| DbError::during("creating pgcrypto extension", e))?;
    }

    MIGRATOR.run(pool).await.map_err(MigrateError::Apply)?;
    Ok(())
}
