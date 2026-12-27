use std::collections::HashMap;

use knievel::auth::{Principal, Role, Scope, TokenType};
use knievel::decisions::{DecisionPlacement, DecisionsRequest, ForceOverride};
use knievel::selection::{Ad, Flight};
use knievel::snapshot::{ProjectSnapshot, SnapshotSite};

pub const PROJECT_ID: &str = "pj_bench0000001";
pub const ORG_ID: &str = "org_bench";
pub const SITE_ID: i64 = 1;
pub const AD_TYPE: i64 = 1;
pub const HMAC_SECRET: &[u8] = b"benchmark-secret-32-bytes-of-data!";
pub const NOW_MS: i64 = 1_700_000_000_000;
pub const SNAPSHOT_VERSION: i64 = 42;

#[derive(Clone, Copy, Debug)]
pub struct SnapshotShape {
    pub n_flights: usize,
    pub ads_per_flight: usize,
    pub selectivity: f32,
}

impl SnapshotShape {
    pub const fn new(n_flights: usize, ads_per_flight: usize, selectivity: f32) -> Self {
        Self {
            n_flights,
            ads_per_flight,
            selectivity,
        }
    }
}

pub fn synthesize_snapshot(shape: SnapshotShape) -> ProjectSnapshot {
    let SnapshotShape {
        n_flights,
        ads_per_flight,
        selectivity,
    } = shape;
    let n_match = ((n_flights as f32) * selectivity).round() as usize;

    let mut flights = Vec::with_capacity(n_flights);
    let mut ads = Vec::with_capacity(n_flights * ads_per_flight);
    for i in 0..n_flights {
        let id = (i + 1) as i64;
        let prio = (i % 5) as i32 + 1;
        let target_site = if i < n_match { SITE_ID } else { SITE_ID + 999 };
        flights.push(Flight {
            id,
            campaign_id: id * 10,
            advertiser_id: id * 100,
            priority_tier: prio,
            start_ms: None,
            end_ms: None,
            site_ids: vec![target_site],
            zone_ids: vec![],
            ad_types: vec![AD_TYPE],
            is_active: true,
        });
        for j in 0..ads_per_flight {
            let ad_id = id * 100 + (j as i64);
            let weight = ((i + j) % 50 + 1) as i32;
            ads.push(Ad {
                id: ad_id,
                flight_id: id,
                creative_id: None,
                weight,
                is_active: true,
            });
        }
    }

    ProjectSnapshot {
        project_id: PROJECT_ID.to_string(),
        org_id_for_event: ORG_ID.to_string(),
        flights,
        ads,
        sites: vec![SnapshotSite {
            id: SITE_ID,
            url: "bench.example".into(),
            aliases: vec![],
        }],
        zones: vec![],
        click_through_urls: HashMap::new(),
        creatives: HashMap::new(),
        hmac_secret: HMAC_SECRET.to_vec(),
        hmac_secret_previous: None,
        allow_force_decision: true,
    }
}

pub fn synthesize_request(n_placements: usize) -> DecisionsRequest {
    let placements = (0..n_placements)
        .map(|i| DecisionPlacement {
            id: format!("slot_{i}"),
            site_id: Some(SITE_ID),
            site_url: None,
            site_external_id: None,
            zone_ids: None,
            ad_types: vec![AD_TYPE],
            count: Some(1),
            force: None,
        })
        .collect();
    DecisionsRequest {
        context: None,
        placements,
        block: None,
        force_reason: None,
    }
}

pub fn synthesize_force_request(forced_ad_id: i64) -> DecisionsRequest {
    DecisionsRequest {
        context: None,
        placements: vec![DecisionPlacement {
            id: "forced_slot".into(),
            site_id: Some(SITE_ID),
            site_url: None,
            site_external_id: None,
            zone_ids: None,
            ad_types: vec![AD_TYPE],
            count: Some(1),
            force: Some(ForceOverride {
                ad_id: Some(forced_ad_id),
                campaign_id: None,
                flight_id: None,
                creative_id: None,
            }),
        }],
        block: None,
        force_reason: Some("benchmark".into()),
    }
}

pub fn synthesize_blocked_request(n_placements: usize, n_blocked: usize) -> DecisionsRequest {
    let mut req = synthesize_request(n_placements);
    let blocked = (1..=(n_blocked as i64)).map(|i| i * 100).collect();
    req.block = Some(knievel::decisions::DecisionBlock {
        creative_ids: None,
        advertiser_ids: Some(blocked),
        campaign_ids: None,
    });
    req
}

pub fn bench_principal() -> Principal {
    Principal {
        token_type: TokenType::Opaque,
        scope: Scope::Org,
        org_id: ORG_ID.into(),
        project_id: None,
        role: Role::Admin,
        actor_id: "tok_bench".into(),
    }
}
