use std::time::Duration;

use sqlx::PgPool;

use crate::leader::LeaderHandle;

#[derive(Debug, thiserror::Error)]
pub enum PartitionError {
    #[error("create partition {leaf}")]
    Create { leaf: String, source: sqlx::Error },
    #[error("alter partition {leaf} for RLS")]
    EnableRls { leaf: String, source: sqlx::Error },
    #[error("list partition leaves")]
    List(#[source] sqlx::Error),
}

// Events still find a partition when no leader has run for this many days.
pub const PREMAKE_DAYS: i64 = 4;
pub const RETENTION_DAYS_DEFAULT: i64 = 30;
pub const TICK_INTERVAL: Duration = Duration::from_secs(60 * 60);

fn day_start_secs(epoch_secs: i64) -> i64 {
    let day = 24 * 60 * 60;
    epoch_secs - epoch_secs.rem_euclid(day)
}

fn leaf_name(day_start_secs: i64) -> String {
    let (y, m, d) = ymd_from_epoch(day_start_secs);
    format!("events_raw_p{y:04}_{m:02}_{d:02}")
}

// Howard Hinnant's civil_from_days:
// https://howardhinnant.github.io/date_algorithms.html#civil_from_days
fn ymd_from_epoch(secs: i64) -> (i32, u32, u32) {
    let days = secs / 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5) + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

pub async fn run_once(pool: &PgPool, retention_days: i64) -> Result<(), PartitionError> {
    let now_secs = epoch_secs_now();
    let today_start = day_start_secs(now_secs);
    for d in 0..PREMAKE_DAYS {
        let day_start = today_start + d * 86_400;
        let day_end = day_start + 86_400;
        let leaf = leaf_name(day_start);
        let sql = format!(
            "CREATE TABLE IF NOT EXISTS knievel.{leaf}
                 PARTITION OF knievel.events_raw
                 FOR VALUES FROM (to_timestamp({day_start})) TO (to_timestamp({day_end}))"
        );
        sqlx::query(&sql)
            .execute(pool)
            .await
            .map_err(|source| PartitionError::Create {
                leaf: leaf.clone(),
                source,
            })?;
        // A leaf inherits the parent's policy but not its ENABLE and FORCE flags.
        let alter = format!(
            "ALTER TABLE knievel.{leaf} ENABLE ROW LEVEL SECURITY;
             ALTER TABLE knievel.{leaf} FORCE ROW LEVEL SECURITY;"
        );
        sqlx::query(&alter)
            .execute(pool)
            .await
            .map_err(|source| PartitionError::EnableRls {
                leaf: leaf.clone(),
                source,
            })?;
    }
    let cutoff = today_start - retention_days * 86_400;
    let cutoff_leaf = leaf_name(cutoff);
    // Leaf names sort by date, so comparing names compares dates.
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT c.relname
           FROM pg_inherits i
           JOIN pg_class p ON p.oid = i.inhparent
           JOIN pg_class c ON c.oid = i.inhrelid
          WHERE p.relname = 'events_raw'
            AND c.relname LIKE 'events_raw_p%'",
    )
    .fetch_all(pool)
    .await
    .map_err(PartitionError::List)?;
    for (leaf,) in rows {
        if leaf < cutoff_leaf && leaf.starts_with("events_raw_p") {
            let sql = format!("ALTER TABLE knievel.events_raw DETACH PARTITION knievel.{leaf}");
            if let Err(e) = sqlx::query(&sql).execute(pool).await {
                tracing::warn!(error = %e, leaf = %leaf, "detach partition failed");
            } else {
                tracing::info!(leaf = %leaf, "detached aged partition");
            }
        }
    }
    Ok(())
}

pub async fn run(pool: PgPool, leader: LeaderHandle, retention_days: i64) {
    let mut tick = tokio::time::interval(TICK_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if !leader.is_leader() {
            continue;
        }
        match run_once(&pool, retention_days).await {
            Ok(()) => {
                leader.record_tick();
            }
            Err(e) => {
                tracing::error!(error = %e, "partition maintenance failed");
            }
        }
    }
}

fn epoch_secs_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_start_is_idempotent_and_truncates() {
        let d = 86_400_i64;
        assert_eq!(day_start_secs(d), d);
        assert_eq!(day_start_secs(d + 1), d);
        assert_eq!(day_start_secs(d + 86_399), d);
        assert_eq!(day_start_secs(d + 86_400), d + 86_400);
    }

    #[test]
    fn leaf_name_format() {
        let s = leaf_name(0);
        assert_eq!(s, "events_raw_p1970_01_01");
        let s = leaf_name(86_400);
        assert_eq!(s, "events_raw_p1970_01_02");
    }

    #[test]
    fn leaf_name_lexical_order_matches_chronological() {
        let a = leaf_name(0);
        let b = leaf_name(86_400 * 30);
        let c = leaf_name(86_400 * 365);
        assert!(a < b);
        assert!(b < c);
    }

    #[test]
    fn ymd_known_anchors() {
        assert_eq!(ymd_from_epoch(0), (1970, 1, 1));
        assert_eq!(ymd_from_epoch(86_400), (1970, 1, 2));
        assert_eq!(ymd_from_epoch(10_957 * 86_400), (2000, 1, 1));
        let mar01_2000 = (10_957 + 31 + 29) * 86_400;
        assert_eq!(ymd_from_epoch(mar01_2000), (2000, 3, 1));
        let feb29_2000 = mar01_2000 - 86_400;
        assert_eq!(ymd_from_epoch(feb29_2000), (2000, 2, 29));
    }
}
