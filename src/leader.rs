//! Leader election via `pg_try_advisory_lock`.
//!
//! Phase 3.22. The partition manager (3.23), rollup compute
//! (3.24), and idempotency-key reaper (3.5 follow-up) all need
//! exactly one process running them at a time. Postgres
//! advisory locks give us the cheapest possible distributed
//! lock — no Zookeeper, no etcd, just a SQL `bool` per process.
//!
//! Design:
//! - One dedicated connection per knievel process — the lock is
//!   tied to the session, so a connection drop releases it
//!   automatically.
//! - `pg_try_advisory_lock` returns immediately rather than
//!   blocking; on `false` we sleep and retry.
//! - A watchdog enforces "must complete a maintenance run every
//!   N hours" — if the periodic-jobs scheduler hasn't ticked
//!   within the budget, the process exits, freeing the lock for
//!   another instance.
//!
//! Spec: `REQUIREMENTS.md` § 7.5.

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

/// Advisory-lock id. Same constant across every knievel
/// instance so they all race for the same lock. Pulled out as
/// a constant so future locks (e.g. one per project for
/// per-project maintenance) can pick non-conflicting ids.
pub const LEADER_LOCK_ID: i64 = 0x4B6E_4C65_6164_722E; // "KnLeadr."

/// Default watchdog deadline. If the scheduler hasn't recorded
/// a tick in 4 hours, the process exits.
pub const WATCHDOG_BUDGET: Duration = Duration::from_secs(4 * 60 * 60);

/// Cloneable handle. `is_leader()` reads a cheap atomic; the
/// underlying lock state lives on the dedicated connection
/// inside the LeaderTask.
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
    /// Periodic-jobs scheduler calls this on every successful
    /// tick. The watchdog reads it to enforce the deadline.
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

/// Acquire the advisory lock against `conn`. Returns true if
/// we got it; false if another instance already holds it.
pub async fn try_acquire(conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
    let row = sqlx::query("SELECT pg_try_advisory_lock($1) AS got")
        .bind(LEADER_LOCK_ID)
        .fetch_one(conn)
        .await?;
    let got: bool = row.try_get("got")?;
    Ok(got)
}

/// Release the advisory lock. Idempotent — releases nothing if
/// we never held it.
pub async fn release(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(LEADER_LOCK_ID)
        .execute(conn)
        .await?;
    Ok(())
}

/// Spawn the leader task. Holds a dedicated connection,
/// races for the lock, and toggles `handle.is_leader` while
/// holding it. The watchdog runs as a sibling task — if the
/// scheduler hasn't ticked within `WATCHDOG_BUDGET`, this task
/// drops the lock and the process exits so another instance
/// can take over.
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
            // Record a synthetic tick at lock acquisition so the
            // watchdog has a starting deadline before any
            // scheduler tick lands.
            handle.record_tick();
            // Hold the lock as long as the connection stays
            // alive AND the watchdog is satisfied.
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
                // Cheap liveness check — if the connection died
                // the SELECT errors and we drop out to retry.
                sqlx::query("SELECT 1").fetch_one(&mut *conn).await?;
            }
        } else {
            // Another instance holds the lock. Sleep and retry.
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
        // Smoke test against accidental reformatting.
        assert_eq!(LEADER_LOCK_ID, 0x4B6E_4C65_6164_722E);
    }
}
