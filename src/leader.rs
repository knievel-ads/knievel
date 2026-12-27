use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use sqlx::{PgConnection, PgPool, Row};
use tokio::time::sleep;

#[derive(Debug, thiserror::Error)]
enum LeaderError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error("watchdog deadline exceeded")]
    WatchdogExpired,
}

// Every instance races for this one id, so any other lock needs a different one.
pub const LEADER_LOCK_ID: i64 = 0x4B6E_4C65_6164_722E;

pub const WATCHDOG_BUDGET: Duration = Duration::from_secs(4 * 60 * 60);

#[derive(Clone, Default)]
pub struct LeaderHandle {
    is_leader: Arc<AtomicBool>,
    last_tick: Arc<Mutex<Option<Instant>>>,
}

impl LeaderHandle {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn is_leader(&self) -> bool {
        self.is_leader.load(Ordering::Acquire)
    }
    pub fn record_tick(&self) {
        let mut g = self
            .last_tick
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *g = Some(Instant::now());
    }
    fn idle_for(&self) -> Duration {
        self.last_tick
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .map_or(Duration::ZERO, |last| last.elapsed())
    }
}

pub async fn try_acquire(conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
    let row = sqlx::query("SELECT pg_try_advisory_lock($1) AS got")
        .bind(LEADER_LOCK_ID)
        .fetch_one(conn)
        .await?;
    let got: bool = row.try_get("got")?;
    Ok(got)
}

pub async fn release(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(LEADER_LOCK_ID)
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn run(pool: PgPool, handle: LeaderHandle) {
    loop {
        if let Err(e) = run_one_session(&pool, &handle).await {
            tracing::warn!(error = %e, "leader session ended; reconnect in 5 s");
        }
        handle.is_leader.store(false, Ordering::Release);
        sleep(Duration::from_secs(5)).await;
    }
}

async fn run_one_session(pool: &PgPool, handle: &LeaderHandle) -> Result<(), LeaderError> {
    let mut conn = pool.acquire().await?;
    loop {
        if try_acquire(&mut conn).await? {
            tracing::info!("became leader");
            handle.is_leader.store(true, Ordering::Release);
            // The watchdog needs a deadline before the scheduler's first tick.
            handle.record_tick();
            loop {
                sleep(Duration::from_secs(30)).await;
                if handle.idle_for() > WATCHDOG_BUDGET {
                    tracing::error!(
                        budget_secs = WATCHDOG_BUDGET.as_secs(),
                        "watchdog deadline exceeded; releasing lock"
                    );
                    if let Err(error) = release(&mut conn).await {
                        tracing::warn!(error = %error, "leader lock release failed");
                    }
                    handle.is_leader.store(false, Ordering::Release);
                    return Err(LeaderError::WatchdogExpired);
                }
                // This fails once the connection has died, and the advisory lock died with it.
                sqlx::query("SELECT 1").fetch_one(&mut *conn).await?;
            }
        } else {
            sleep(Duration::from_secs(5)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_default_is_follower() {
        let h = LeaderHandle::new();
        assert!(!h.is_leader());
    }

    #[tokio::test]
    async fn handle_record_tick_updates_state() {
        let h = LeaderHandle::new();
        assert!(h.last_tick.lock().unwrap().is_none());
        h.record_tick();
        assert!(h.last_tick.lock().unwrap().is_some());
    }

    #[test]
    fn lock_id_is_stable_constant() {
        assert_eq!(LEADER_LOCK_ID, 0x4B6E_4C65_6164_722E);
    }
}
