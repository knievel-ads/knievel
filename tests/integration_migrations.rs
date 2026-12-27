use testlib::Result;

#[tokio::test]
async fn migrations_apply_and_config_version_increments() -> Result<()> {
    if std::env::var("DATABASE_URL").is_err() {
        eprintln!(
            "DATABASE_URL not set; skipping. CI's Postgres service \
             container provides this."
        );
        return Ok(());
    }

    let db = testlib::db::ephemeral().await?;

    let v: i64 = sqlx::query_scalar("SELECT nextval('knievel.config_version')")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(v, 1, "first nextval = START WITH value");

    let v: i64 = sqlx::query_scalar("SELECT nextval('knievel.config_version')")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(v, 2, "second nextval = 2");

    let last: i64 = sqlx::query_scalar("SELECT last_value FROM knievel.config_version")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(last, 2);

    let count: i64 = sqlx::query_scalar("SELECT count(*)::bigint FROM knievel._sqlx_migrations")
        .fetch_one(&db.pool)
        .await?;
    assert!(count >= 1, "at least one migration tracked, got {count}");

    testlib::db::ephemeral_drop(db).await?;
    Ok(())
}

#[tokio::test]
async fn migrate_run_is_idempotent_when_schema_preexists() -> Result<()> {
    if std::env::var("DATABASE_URL").is_err() {
        eprintln!(
            "DATABASE_URL not set; skipping. CI's Postgres service \
             container provides this."
        );
        return Ok(());
    }

    let db = testlib::db::ephemeral().await?;
    knievel::migrate::run(&db.pool).await?;

    testlib::db::ephemeral_drop(db).await?;
    Ok(())
}
