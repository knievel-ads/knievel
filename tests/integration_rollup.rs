use std::time::{SystemTime, UNIX_EPOCH};
use testlib::Result;

use knievel::cli::seed_demo::{run, SeedDemoArgs, SeedDemoOutput};

fn skip_if_no_db() -> bool {
    if std::env::var("DATABASE_URL").is_err() {
        eprintln!("DATABASE_URL not set; skipping.");
        return true;
    }
    false
}

async fn seed(db_url: &str, org: &str, project: &str) -> Result<SeedDemoOutput> {
    Ok(run(SeedDemoArgs {
        database_url: db_url.to_string(),
        org_external_id: org.to_string(),
        project_external_id: project.to_string(),
        token: None,
        write_token_to: None,
    })
    .await?)
}

async fn seed_events(
    pool: &sqlx::PgPool,
    out: &SeedDemoOutput,
    ts_secs: i64,
    n: i64,
) -> Result<()> {
    let mut tx = knievel::db::begin_bound(pool, &out.org_id, Some(&out.project_id)).await?;
    for _ in 0..n {
        sqlx::query(
            "INSERT INTO knievel.events_raw
                (ts, org_id, project_id, kind, site_id, zone_id,
                 ad_id, creative_id, flight_id, is_duplicate)
             VALUES (to_timestamp($1::double precision),
                     $2, $3, 0, $4, $5, $6, $7, $8, false)",
        )
        .bind(ts_secs)
        .bind(&out.org_id)
        .bind(&out.project_id)
        .bind(out.site_id)
        .bind(out.zone_id)
        .bind(out.ad_id)
        .bind(out.creative_id)
        .bind(out.flight_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn seed_impressions(
    pool: &sqlx::PgPool,
    out: &SeedDemoOutput,
    ts_secs: i64,
    n: i64,
) -> Result<()> {
    let mut tx = knievel::db::begin_bound(pool, &out.org_id, Some(&out.project_id)).await?;
    for _ in 0..n {
        sqlx::query(
            "INSERT INTO knievel.events_raw
                (ts, org_id, project_id, kind, ad_id, creative_id, is_duplicate)
             VALUES (to_timestamp($1::double precision), $2, $3, 1, $4, $5, false)",
        )
        .bind(ts_secs)
        .bind(&out.org_id)
        .bind(&out.project_id)
        .bind(out.ad_id)
        .bind(out.creative_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn rollup_count(pool: &sqlx::PgPool, out: &SeedDemoOutput, kind: i16) -> Result<i64> {
    let mut tx = knievel::db::begin_bound(pool, &out.org_id, Some(&out.project_id)).await?;
    let total: Option<i64> = sqlx::query_scalar(
        "SELECT sum(count)::bigint FROM knievel.events_rollup
         WHERE project_id = $1 AND kind = $2",
    )
    .bind(&out.project_id)
    .bind(kind)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(total.unwrap_or(0))
}

#[tokio::test]
async fn rollup_aggregates_events_across_tenants() -> Result<()> {
    if skip_if_no_db() {
        return Ok(());
    }
    let db = testlib::db::ephemeral().await?;

    let a = seed(&db.url, "rollup-org-a", "rollup-project-a").await?;
    let b = seed(&db.url, "rollup-org-b", "rollup-project-b").await?;

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let target = (now_secs - now_secs.rem_euclid(3600)) - 3600;
    let event_ts = target - 1800;

    seed_events(&db.pool, &a, event_ts, 3).await?;
    seed_events(&db.pool, &b, event_ts, 2).await?;
    seed_impressions(&db.pool, &a, event_ts, 1).await?;

    let wm = knievel::rollup::run_once(&db.pool).await?;
    assert!(wm >= target, "watermark advanced past the event hour");

    assert_eq!(
        rollup_count(&db.pool, &a, 0).await?,
        3,
        "A decisions rolled up"
    );
    assert_eq!(
        rollup_count(&db.pool, &b, 0).await?,
        2,
        "B decisions rolled up"
    );
    assert_eq!(
        rollup_count(&db.pool, &a, 1).await?,
        1,
        "A impression (NULL dims) rolled up, not wedged"
    );

    let wm2 = knievel::rollup::run_once(&db.pool).await?;
    assert!(wm2 >= wm);
    assert_eq!(
        rollup_count(&db.pool, &a, 0).await?,
        3,
        "A stable on re-run"
    );
    assert_eq!(
        rollup_count(&db.pool, &b, 0).await?,
        2,
        "B stable on re-run"
    );

    testlib::db::ephemeral_drop(db).await?;
    Ok(())
}
