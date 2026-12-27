use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::env;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum FixtureError {
    #[error("DATABASE_URL must point at a Postgres cluster admin connection")]
    DatabaseUrl(#[source] env::VarError),
    #[error("malformed DATABASE_URL: no path slash")]
    UrlWithoutPath,
    #[error("{operation}")]
    Query {
        operation: String,
        source: sqlx::Error,
    },
    #[error("applying migrations")]
    Migrate(#[source] sqlx::migrate::MigrateError),
}

impl FixtureError {
    fn during(operation: impl Into<String>, source: sqlx::Error) -> Self {
        Self::Query {
            operation: operation.into(),
            source,
        }
    }
}

pub struct EphemeralDb {
    pub pool: PgPool,
    pub url: String,
    pub name: String,
}

pub async fn ephemeral() -> Result<EphemeralDb, FixtureError> {
    let admin_url = env::var("DATABASE_URL").map_err(FixtureError::DatabaseUrl)?;

    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .map_err(|e| FixtureError::during("connecting to admin DB", e))?;

    // The Postgres image's user is a superuser, and a superuser bypasses even forced RLS, so every
    // isolation test would pass for the wrong reason.
    {
        let mut tx = admin
            .begin()
            .await
            .map_err(|e| FixtureError::during("opening role-downgrade tx", e))?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('knievel_testlib_role_setup')::bigint)")
            .execute(&mut *tx)
            .await
            .map_err(|e| FixtureError::during("acquiring role-setup advisory lock", e))?;
        let is_super: bool =
            sqlx::query_scalar("SELECT rolsuper FROM pg_roles WHERE rolname = current_user")
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| FixtureError::during("checking admin role attributes", e))?;
        if is_super {
            // Only a superuser can grant BYPASSRLS, so the loader role is made before this role is
            // demoted.
            sqlx::query(
                "DO $$ BEGIN \
                   CREATE ROLE knievel_loader NOLOGIN BYPASSRLS; \
                 EXCEPTION WHEN duplicate_object THEN NULL; END $$",
            )
            .execute(&mut *tx)
            .await
            .map_err(|e| FixtureError::during("creating knievel_loader role", e))?;
            sqlx::query("GRANT knievel_loader TO current_user")
                .execute(&mut *tx)
                .await
                .map_err(|e| FixtureError::during("granting knievel_loader to app role", e))?;
            // Postgres 16.13 refuses `ALTER ROLE CURRENT_USER NOSUPERUSER` even for a superuser,
            // so the role is named.
            let role_name: String = sqlx::query_scalar("SELECT current_user::text")
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| FixtureError::during("reading current_user for role name", e))?;
            let quoted = format!("\"{}\"", role_name.replace('"', "\"\""));
            let alter_sql = format!("ALTER ROLE {quoted} NOSUPERUSER CREATEDB");
            sqlx::query("SAVEPOINT role_downgrade")
                .execute(&mut *tx)
                .await
                .map_err(|e| FixtureError::during("opening role-downgrade savepoint", e))?;
            let altered = sqlx::query(&alter_sql).execute(&mut *tx).await;
            match altered {
                Ok(_) => {
                    sqlx::query("RELEASE SAVEPOINT role_downgrade")
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| {
                            FixtureError::during("releasing role-downgrade savepoint", e)
                        })?;
                }
                Err(e) => {
                    sqlx::query("ROLLBACK TO SAVEPOINT role_downgrade")
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| {
                            FixtureError::during("rolling back role-downgrade savepoint", e)
                        })?;
                    let still: bool = sqlx::query_scalar(
                        "SELECT rolsuper FROM pg_roles WHERE rolname = current_user",
                    )
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(|e| {
                        FixtureError::during("re-checking role state after ALTER failed", e)
                    })?;
                    if still {
                        let diag: (String, String, bool, bool, bool, bool, String, String) =
                            sqlx::query_as(
                                "SELECT current_user::text, session_user::text,
                                    rolsuper, rolinherit, rolcreaterole, rolcreatedb,
                                    current_setting('is_superuser')::text,
                                    version()::text
                             FROM pg_roles WHERE rolname = current_user",
                            )
                            .fetch_one(&mut *tx)
                            .await
                            .unwrap_or_default();
                        return Err(FixtureError::during(
                            format!(
                                "downgrading admin role from SUPERUSER \
                             (current_user={}, session_user={}, \
                             rolsuper={}, rolinherit={}, rolcreaterole={}, rolcreatedb={}, \
                             is_superuser_guc={}, pg_version={:?})",
                                diag.0, diag.1, diag.2, diag.3, diag.4, diag.5, diag.6, diag.7
                            ),
                            e,
                        ));
                    }
                }
            }
        }
        tx.commit()
            .await
            .map_err(|e| FixtureError::during("committing role-downgrade tx", e))?;
    }

    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let name = format!("knievel_test_{}", &suffix[..16]);

    sqlx::query(&format!("CREATE DATABASE \"{name}\""))
        .execute(&admin)
        .await
        .map_err(|e| FixtureError::during(format!("creating test database {name}"), e))?;
    drop(admin);

    let url = replace_dbname_in_url(&admin_url, &name)?;
    // The `search_path` puts sqlx's `_sqlx_migrations` table in the `knievel` schema.
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET search_path TO knievel, public")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await
        .map_err(|e| FixtureError::during("connecting to ephemeral DB", e))?;

    sqlx::query("CREATE SCHEMA IF NOT EXISTS knievel")
        .execute(&pool)
        .await
        .map_err(|e| FixtureError::during("creating knievel schema", e))?;
    sqlx::query("CREATE EXTENSION IF NOT EXISTS pgcrypto")
        .execute(&pool)
        .await
        .map_err(|e| FixtureError::during("creating pgcrypto extension", e))?;

    let migrator = sqlx::migrate::Migrator::new(migrations_dir())
        .await
        .map_err(FixtureError::Migrate)?;
    migrator.run(&pool).await.map_err(FixtureError::Migrate)?;

    // BYPASSRLS lifts row policies but not table privileges, so the loader still needs these
    // grants.
    sqlx::query(
        "DO $$ BEGIN \
           IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'knievel_loader') THEN \
             GRANT USAGE ON SCHEMA knievel TO knievel_loader; \
             GRANT SELECT ON ALL TABLES IN SCHEMA knievel TO knievel_loader; \
             GRANT SELECT ON ALL SEQUENCES IN SCHEMA knievel TO knievel_loader; \
             GRANT INSERT, UPDATE ON knievel.events_rollup TO knievel_loader; \
             GRANT UPDATE ON knievel.events_rollup_watermark TO knievel_loader; \
           END IF; \
         END $$",
    )
    .execute(&pool)
    .await
    .map_err(|e| FixtureError::during("granting loader role privileges", e))?;

    Ok(EphemeralDb { pool, url, name })
}

// Clones of the pool can outlive `close()`, and Postgres refuses to drop a database with open
// connections, so they are terminated first.
pub async fn ephemeral_drop(db: EphemeralDb) -> Result<(), FixtureError> {
    let admin_url = env::var("DATABASE_URL").map_err(FixtureError::DatabaseUrl)?;
    let pool = db.pool;
    pool.close().await;
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .map_err(|e| FixtureError::during("connecting to admin DB", e))?;
    sqlx::query(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
         WHERE datname = $1 AND pid <> pg_backend_pid() \
           AND usename = current_user",
    )
    .bind(&db.name)
    .execute(&admin)
    .await
    .map_err(|e| FixtureError::during("terminating lingering backends on ephemeral DB", e))?;
    sqlx::query(&format!("DROP DATABASE IF EXISTS \"{}\"", db.name))
        .execute(&admin)
        .await
        .map_err(|e| FixtureError::during("dropping ephemeral DB", e))?;
    Ok(())
}

fn migrations_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../migrations")
}

fn replace_dbname_in_url(url: &str, new_dbname: &str) -> Result<String, FixtureError> {
    let (base, tail) = match url.find('?') {
        Some(i) => (&url[..i], &url[i..]),
        None => (url, ""),
    };
    let last_slash = base.rfind('/').ok_or(FixtureError::UrlWithoutPath)?;
    Ok(format!("{}{}{}", &base[..last_slash + 1], new_dbname, tail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_dbname_replacement() {
        assert_eq!(
            replace_dbname_in_url("postgres://u:p@h:5432/old?sslmode=require", "new").unwrap(),
            "postgres://u:p@h:5432/new?sslmode=require"
        );
        assert_eq!(
            replace_dbname_in_url("postgres://u:p@h/old", "fresh").unwrap(),
            "postgres://u:p@h/fresh"
        );
    }
}
