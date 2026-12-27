use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use sqlx::{PgPool, Row};
use tokio::sync::Notify;

use crate::selection::{Ad, Flight};

#[derive(Debug, Default, Clone)]
pub struct Snapshot {
    pub config_version: i64,
    pub projects: HashMap<String, Arc<ProjectSnapshot>>,
}

#[derive(Debug, Default)]
pub struct ProjectSnapshot {
    pub project_id: String,
    pub org_id_for_event: String,
    pub flights: Vec<Flight>,
    pub ads: Vec<Ad>,
    pub sites: Vec<SnapshotSite>,
    pub zones: Vec<SnapshotZone>,
    pub click_through_urls: HashMap<i64, String>,
    pub creatives: HashMap<i64, SnapshotCreative>,
    pub hmac_secret: Vec<u8>,
    pub hmac_secret_previous: Option<Vec<u8>>,
    pub allow_force_decision: bool,
}

#[derive(Debug, Clone)]
pub struct SnapshotSite {
    pub id: i64,
    pub url: String,
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SnapshotCreative {
    pub id: i64,
    pub kind: String,
    pub image_url: Option<String>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub alt: Option<String>,
    pub body: Option<String>,
    pub template_name: Option<String>,
    pub template_source: Option<String>,
    pub values: serde_json::Value,
    pub click_through_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SnapshotZone {
    pub id: i64,
    pub site_id: i64,
}

#[derive(Clone)]
pub struct SnapshotStore {
    inner: Arc<RwLock<Arc<Snapshot>>>,
    pub bumped: Arc<Notify>,
}

impl SnapshotStore {
    pub fn new(initial: Snapshot) -> Self {
        Self {
            inner: Arc::new(RwLock::new(Arc::new(initial))),
            bumped: Arc::new(Notify::new()),
        }
    }

    pub fn empty() -> Self {
        Self::new(Snapshot::default())
    }

    pub fn read(&self) -> Arc<Snapshot> {
        Arc::clone(&self.inner.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn swap(&self, next: Snapshot) {
        let mut guard = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        *guard = Arc::new(next);
        drop(guard);
        self.bumped.notify_waiters();
    }
}

impl Default for SnapshotStore {
    fn default() -> Self {
        Self::empty()
    }
}

pub async fn read_config_version(pool: &PgPool) -> Result<i64, sqlx::Error> {
    let row = sqlx::query("SELECT last_value FROM knievel.config_version")
        .fetch_one(pool)
        .await?;
    let v: i64 = row.try_get(0)?;
    Ok(v)
}

pub async fn run_loader<F, Fut>(pool: PgPool, store: SnapshotStore, mut reload: F)
where
    F: FnMut(PgPool) -> Fut + Send,
    Fut: std::future::Future<Output = Result<Snapshot, sqlx::Error>> + Send,
{
    use tokio::time::{interval, MissedTickBehavior};
    let mut tick = interval(Duration::from_secs(5));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

    match reload(pool.clone()).await {
        Ok(snap) => store.swap(snap),
        Err(e) => tracing::error!(error = %e, "snapshot cold load failed; will retry"),
    }

    // There is no NOTIFY listener, so this poll alone bounds how stale a snapshot gets.
    loop {
        tick.tick().await;
        let cur_version = store.read().config_version;
        let db_version = match read_config_version(&pool).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "config_version poll failed");
                continue;
            }
        };
        if db_version <= cur_version {
            continue;
        }
        match reload(pool.clone()).await {
            Ok(snap) => store.swap(snap),
            Err(e) => tracing::error!(error = %e, "snapshot reload failed; will retry"),
        }
    }
}

// The snapshot spans every tenant, so it is read as the role that bypasses RLS; `SET LOCAL` ends
// that with the transaction.
pub async fn load_snapshot(pool: PgPool) -> Result<Snapshot, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL ROLE knievel_loader")
        .execute(&mut *tx)
        .await?;

    let config_version: i64 = sqlx::query("SELECT last_value FROM knievel.config_version")
        .fetch_one(&mut *tx)
        .await?
        .try_get(0)?;

    let mut projects: HashMap<String, ProjectSnapshot> = HashMap::new();
    for r in sqlx::query(
        "SELECT id, org_id, hmac_secret, allow_force_decision \
         FROM knievel.projects WHERE is_active",
    )
    .fetch_all(&mut *tx)
    .await?
    {
        let id: String = r.try_get("id")?;
        projects.insert(
            id.clone(),
            ProjectSnapshot {
                project_id: id,
                org_id_for_event: r.try_get("org_id")?,
                hmac_secret: r.try_get("hmac_secret")?,
                // The `projects` table holds no previous secret, so a rotated secret has no
                // overlap yet.
                hmac_secret_previous: None,
                allow_force_decision: r.try_get("allow_force_decision")?,
                ..Default::default()
            },
        );
    }

    for r in sqlx::query(
        "SELECT f.project_id, f.id, f.campaign_id, c.advertiser_id, p.tier, \
                (extract(epoch from f.start_date) * 1000)::bigint AS start_ms, \
                (extract(epoch from f.end_date)   * 1000)::bigint AS end_ms, \
                f.site_ids, f.zone_ids, f.ad_types, f.is_active \
         FROM knievel.flights f \
         JOIN knievel.priorities p ON p.id = f.priority_id \
         JOIN knievel.campaigns  c ON c.id = f.campaign_id",
    )
    .fetch_all(&mut *tx)
    .await?
    {
        let pid: String = r.try_get("project_id")?;
        if let Some(proj) = projects.get_mut(&pid) {
            proj.flights.push(crate::selection::Flight {
                id: r.try_get("id")?,
                campaign_id: r.try_get("campaign_id")?,
                advertiser_id: r.try_get("advertiser_id")?,
                priority_tier: r.try_get("tier")?,
                start_ms: r.try_get("start_ms")?,
                end_ms: r.try_get("end_ms")?,
                site_ids: r.try_get("site_ids")?,
                zone_ids: r.try_get("zone_ids")?,
                ad_types: r.try_get("ad_types")?,
                is_active: r.try_get("is_active")?,
            });
        }
    }

    for r in sqlx::query(
        "SELECT project_id, id, flight_id, creative_id, weight, is_active FROM knievel.ads",
    )
    .fetch_all(&mut *tx)
    .await?
    {
        let pid: String = r.try_get("project_id")?;
        if let Some(proj) = projects.get_mut(&pid) {
            proj.ads.push(crate::selection::Ad {
                id: r.try_get("id")?,
                flight_id: r.try_get("flight_id")?,
                creative_id: r.try_get("creative_id")?,
                weight: r.try_get("weight")?,
                is_active: r.try_get("is_active")?,
            });
        }
    }

    for r in sqlx::query("SELECT project_id, id, url, aliases FROM knievel.sites")
        .fetch_all(&mut *tx)
        .await?
    {
        let pid: String = r.try_get("project_id")?;
        if let Some(proj) = projects.get_mut(&pid) {
            proj.sites.push(SnapshotSite {
                id: r.try_get("id")?,
                url: r.try_get("url")?,
                aliases: r.try_get("aliases")?,
            });
        }
    }

    for r in sqlx::query("SELECT project_id, id, site_id FROM knievel.zones")
        .fetch_all(&mut *tx)
        .await?
    {
        let pid: String = r.try_get("project_id")?;
        if let Some(proj) = projects.get_mut(&pid) {
            proj.zones.push(SnapshotZone {
                id: r.try_get("id")?,
                site_id: r.try_get("site_id")?,
            });
        }
    }

    for r in sqlx::query(
        "SELECT a.project_id, a.id AS ad_id, c.click_through_url \
         FROM knievel.ads a \
         JOIN knievel.creatives c ON c.id = a.creative_id \
         WHERE c.click_through_url IS NOT NULL",
    )
    .fetch_all(&mut *tx)
    .await?
    {
        let pid: String = r.try_get("project_id")?;
        if let Some(proj) = projects.get_mut(&pid) {
            let ad_id: i64 = r.try_get("ad_id")?;
            let url: String = r.try_get("click_through_url")?;
            proj.click_through_urls.insert(ad_id, url);
        }
    }

    // The loader bypasses RLS and `template_id` can reference any project's template, so the
    // `ct.project_id` predicate alone keeps another tenant's template out.
    for r in sqlx::query(
        "SELECT c.project_id, c.id, c.kind, c.image_url, c.width, c.height, \
                c.alt, c.body, c.values, c.click_through_url, \
                ct.name AS template_name, ct.template AS template_source \
         FROM knievel.creatives c \
         LEFT JOIN knievel.creative_templates ct \
                ON ct.id = c.template_id AND ct.project_id = c.project_id",
    )
    .fetch_all(&mut *tx)
    .await?
    {
        let pid: String = r.try_get("project_id")?;
        if let Some(proj) = projects.get_mut(&pid) {
            let id: i64 = r.try_get("id")?;
            let values: Option<serde_json::Value> = r.try_get("values")?;
            proj.creatives.insert(
                id,
                SnapshotCreative {
                    id,
                    kind: r.try_get("kind")?,
                    image_url: r.try_get("image_url")?,
                    width: r.try_get("width")?,
                    height: r.try_get("height")?,
                    alt: r.try_get("alt")?,
                    body: r.try_get("body")?,
                    template_name: r.try_get("template_name")?,
                    template_source: r.try_get("template_source")?,
                    values: values.unwrap_or_else(|| serde_json::json!({})),
                    click_through_url: r.try_get("click_through_url")?,
                },
            );
        }
    }

    tx.commit().await?;

    Ok(Snapshot {
        config_version,
        projects: projects
            .into_iter()
            .map(|(k, v)| (k, Arc::new(v)))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_snap(v: i64) -> Snapshot {
        Snapshot {
            config_version: v,
            projects: HashMap::new(),
        }
    }

    #[test]
    fn store_atomic_swap_visible_to_readers() {
        let s = SnapshotStore::new(make_snap(1));
        assert_eq!(s.read().config_version, 1);
        s.swap(make_snap(2));
        assert_eq!(s.read().config_version, 2);
    }

    #[test]
    fn store_read_holds_consistent_view_across_swaps() {
        let s = SnapshotStore::new(make_snap(1));
        let pre = s.read();
        s.swap(make_snap(2));
        assert_eq!(pre.config_version, 1);
        assert_eq!(s.read().config_version, 2);
    }

    #[tokio::test]
    async fn store_signals_bumped_on_swap() {
        let s = SnapshotStore::new(make_snap(1));
        let s2 = s.clone();
        let waiter = tokio::spawn(async move {
            s2.bumped.notified().await;
            s2.read().config_version
        });
        tokio::task::yield_now().await;
        s.swap(make_snap(7));
        let v = waiter.await.unwrap();
        assert_eq!(v, 7);
    }

    #[test]
    fn project_snapshot_default_is_empty() {
        let p = ProjectSnapshot::default();
        assert!(p.flights.is_empty());
        assert!(p.ads.is_empty());
        assert!(p.sites.is_empty());
        assert!(p.zones.is_empty());
        assert!(p.hmac_secret.is_empty());
        assert!(p.hmac_secret_previous.is_none());
        assert!(p.org_id_for_event.is_empty());
        assert!(p.click_through_urls.is_empty());
        assert!(p.creatives.is_empty());
        assert!(!p.allow_force_decision);
    }
}
