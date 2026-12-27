use testlib::tenant::begin_bound;
use testlib::Result;

#[tokio::test]
async fn audit_log_is_append_only_and_tenant_scoped() -> Result<()> {
    if std::env::var("DATABASE_URL").is_err() {
        eprintln!("DATABASE_URL not set; skipping.");
        return Ok(());
    }

    let db = testlib::db::ephemeral().await?;

    for org in ["org_a", "org_b"] {
        let mut tx = begin_bound(&db.pool, org, None).await?;
        sqlx::query("INSERT INTO knievel.organizations (id, name) VALUES ($1, $2)")
            .bind(org)
            .bind(format!("Org {}", org.to_uppercase()))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }

    for org in ["org_a", "org_b"] {
        let mut tx = begin_bound(&db.pool, org, None).await?;
        sqlx::query(
            "INSERT INTO knievel.audit_log (org_id, actor, operation, reason)
             VALUES ($1, 'test-actor', 'test.operation', 'fixture')",
        )
        .bind(org)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }

    {
        let mut tx = begin_bound(&db.pool, "org_a", None).await?;
        let count: i64 = sqlx::query_scalar("SELECT count(*)::bigint FROM knievel.audit_log")
            .fetch_one(&mut *tx)
            .await?;
        assert_eq!(count, 1, "org A session sees only its own row");

        let visible_org: String = sqlx::query_scalar("SELECT org_id FROM knievel.audit_log")
            .fetch_one(&mut *tx)
            .await?;
        assert_eq!(visible_org, "org_a");
        tx.rollback().await?;
    }

    {
        let mut tx = begin_bound(&db.pool, "org_a", None).await?;
        let result =
            sqlx::query("UPDATE knievel.audit_log SET reason = 'tampered' WHERE org_id = 'org_a'")
                .execute(&mut *tx)
                .await?;
        assert_eq!(
            result.rows_affected(),
            0,
            "UPDATE on audit_log must affect zero rows (RLS default-deny)"
        );
        tx.commit().await?;
    }

    {
        let mut tx = begin_bound(&db.pool, "org_a", None).await?;
        let reason: String = sqlx::query_scalar("SELECT reason FROM knievel.audit_log")
            .fetch_one(&mut *tx)
            .await?;
        assert_eq!(
            reason, "fixture",
            "audit row content survived UPDATE attempt"
        );
        tx.rollback().await?;
    }

    {
        let mut tx = begin_bound(&db.pool, "org_a", None).await?;
        let result = sqlx::query("DELETE FROM knievel.audit_log WHERE org_id = 'org_a'")
            .execute(&mut *tx)
            .await?;
        assert_eq!(
            result.rows_affected(),
            0,
            "DELETE on audit_log must affect zero rows (RLS default-deny)"
        );
        tx.commit().await?;
    }

    {
        let mut tx = begin_bound(&db.pool, "org_a", None).await?;
        let count: i64 = sqlx::query_scalar("SELECT count(*)::bigint FROM knievel.audit_log")
            .fetch_one(&mut *tx)
            .await?;
        assert_eq!(count, 1, "audit row still present after DELETE attempt");
        tx.rollback().await?;
    }

    {
        let mut tx = begin_bound(&db.pool, "org_a", None).await?;
        let result = sqlx::query(
            "INSERT INTO knievel.audit_log (org_id, actor, operation)
             VALUES ('org_b', 'attacker', 'cross.tenant')",
        )
        .execute(&mut *tx)
        .await;
        assert!(
            result.is_err(),
            "WITH CHECK should reject inserting an audit row whose org_id != bound org_id"
        );
        tx.rollback().await?;
    }

    testlib::db::ephemeral_drop(db).await?;
    Ok(())
}
