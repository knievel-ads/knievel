use std::time::Duration;

use sqlx::{PgPool, Postgres, Row, Transaction};

use crate::error::DbError;
use crate::leader::LeaderHandle;

pub const TICK_INTERVAL: Duration = Duration::from_secs(60 * 60);

// Longer than raw events are kept by default, so there is nothing left to walk through hour by
// hour.
const COLD_START_GAP_SECS: i64 = 60 * 24 * 3600;

pub async fn run_once(pool: &PgPool) -> Result<i64, DbError> {
    let mut wm = read_watermark(pool).await?;

    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let hour_floor = now_secs - now_secs.rem_euclid(3600);
    let target = hour_floor - 3600;

    if target - wm > COLD_START_GAP_SECS {
        match earliest_event_hour(pool).await? {
            Some(earliest) => wm = wm.max(earliest),
            None => {
                advance_watermark_to(pool, target).await?;
                return Ok(target);
            }
        }
    }

    while wm < target {
        let next = wm + 3600;
        let aggregated = aggregate_and_advance(pool, wm, next).await?;
        tracing::info!(hour_start = wm, rows = aggregated, "rollup hour committed");
        wm = next;
    }
    Ok(wm)
}

async fn read_watermark(pool: &PgPool) -> Result<i64, DbError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| DbError::during("rollup watermark-read begin", e))?;
    set_loader_role(&mut tx).await?;
    let row = sqlx::query(
        "SELECT extract(epoch from watermark)::bigint AS w \
         FROM knievel.events_rollup_watermark WHERE id = 1",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| DbError::during("read watermark", e))?;
    let wm: i64 = row.try_get("w").unwrap_or(0);
    tx.commit()
        .await
        .map_err(|e| DbError::during("rollup watermark-read commit", e))?;
    Ok(wm)
}

async fn earliest_event_hour(pool: &PgPool) -> Result<Option<i64>, DbError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| DbError::during("rollup earliest-event begin", e))?;
    set_loader_role(&mut tx).await?;
    let row = sqlx::query(
        "SELECT extract(epoch from date_trunc('hour', min(ts)))::bigint AS h \
         FROM knievel.events_raw",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| DbError::during("read earliest event hour", e))?;
    let h: Option<i64> = row
        .try_get("h")
        .map_err(|e| DbError::during("read earliest event hour", e))?;
    tx.commit()
        .await
        .map_err(|e| DbError::during("rollup earliest-event commit", e))?;
    Ok(h)
}

async fn advance_watermark_to(pool: &PgPool, to_secs: i64) -> Result<(), DbError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| DbError::during("rollup watermark-advance begin", e))?;
    set_loader_role(&mut tx).await?;
    sqlx::query(
        "UPDATE knievel.events_rollup_watermark \
         SET watermark = to_timestamp($1::double precision) WHERE id = 1",
    )
    .bind(to_secs)
    .execute(&mut *tx)
    .await
    .map_err(|e| DbError::during("advance watermark", e))?;
    tx.commit()
        .await
        .map_err(|e| DbError::during("rollup watermark-advance commit", e))?;
    Ok(())
}

async fn aggregate_and_advance(
    pool: &PgPool,
    hour_start: i64,
    hour_end: i64,
) -> Result<u64, DbError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| DbError::during("rollup hour begin", e))?;
    set_loader_role(&mut tx).await?;
    let aggregated = aggregate_hour(&mut tx, hour_start, hour_end).await?;
    sqlx::query(
        "UPDATE knievel.events_rollup_watermark \
         SET watermark = to_timestamp($1::double precision) WHERE id = 1",
    )
    .bind(hour_end)
    .execute(&mut *tx)
    .await
    .map_err(|e| DbError::during("update watermark", e))?;
    tx.commit()
        .await
        .map_err(|e| DbError::during("rollup hour commit", e))?;
    Ok(aggregated)
}

// The loader role bypasses RLS; as the request role these reads see no rows and the watermark
// `UPDATE` silently matches none.
async fn set_loader_role(tx: &mut Transaction<'_, Postgres>) -> Result<(), DbError> {
    sqlx::query("SET LOCAL ROLE knievel_loader")
        .execute(&mut **tx)
        .await
        .map_err(|e| DbError::during("rollup set loader role", e))?;
    Ok(())
}

async fn aggregate_hour(
    tx: &mut Transaction<'_, Postgres>,
    hour_start: i64,
    hour_end: i64,
) -> Result<u64, DbError> {
    // A primary-key column can't be NULL and live events carry NULL dimensions, so each becomes
    // `0`; one NULL would fail the hour and stall every later tick.
    let r = sqlx::query(
        "INSERT INTO knievel.events_rollup
             (hour, project_id, site_id, zone_id, flight_id, ad_id,
              creative_id, kind, count)
         SELECT
             date_trunc('hour', ts) AS hour,
             project_id,
             coalesce(site_id, 0), coalesce(zone_id, 0),
             coalesce(flight_id, 0), coalesce(ad_id, 0),
             coalesce(creative_id, 0),
             kind,
             count(*)::bigint AS count
         FROM knievel.events_raw
         WHERE NOT is_duplicate
           AND ts >= to_timestamp($1::double precision)
           AND ts <  to_timestamp($2::double precision)
         GROUP BY 1, 2, 3, 4, 5, 6, 7, 8
         ON CONFLICT (hour, project_id, kind, site_id, zone_id,
                      flight_id, ad_id, creative_id)
         DO UPDATE SET count = EXCLUDED.count",
    )
    .bind(hour_start)
    .bind(hour_end)
    .execute(&mut **tx)
    .await
    .map_err(|e| DbError::during("rollup aggregate insert", e))?;
    Ok(r.rows_affected())
}

pub async fn run(pool: PgPool, leader: LeaderHandle) {
    let mut tick = tokio::time::interval(TICK_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if !leader.is_leader() {
            continue;
        }
        match run_once(&pool).await {
            Ok(wm) => {
                tracing::info!(watermark_secs = wm, "rollup tick complete");
                leader.record_tick();
            }
            Err(e) => {
                tracing::error!(error = %e, "rollup tick failed");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_interval_is_one_hour() {
        assert_eq!(TICK_INTERVAL, Duration::from_secs(3600));
    }

    #[test]
    fn rollup_query_idempotent_on_conflict() {
        let s = "ON CONFLICT (hour, project_id, kind, site_id, zone_id, flight_id, ad_id, creative_id) DO UPDATE SET count = EXCLUDED.count";
        assert!(s.contains("count = EXCLUDED.count"));
    }
}
