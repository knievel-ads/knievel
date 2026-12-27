use std::sync::Arc;

use sqlx::PgPool;

use crate::auth::jwt::JwtVerifier;
use crate::config::AdminUiConfig;
use crate::events::EventSender;
use crate::image_upload::InMemoryStore;
use crate::leader::LeaderHandle;
use crate::snapshot::SnapshotStore;

#[derive(Clone, Default)]
pub struct AppState {
    pub db: Option<PgPool>,
    pub snapshot: SnapshotStore,
    pub events: Option<EventSender>,
    pub leader: LeaderHandle,
    pub image_store: Option<Arc<InMemoryStore>>,
    pub decisions: DecisionFlags,
    pub admin_ui: AdminUiConfig,
    pub jwt_verifier: JwtVerifier,
}

#[derive(Clone, Copy, Debug)]
pub struct DecisionFlags {
    pub force_overrides_enabled: bool,
}

impl Default for DecisionFlags {
    fn default() -> Self {
        Self {
            force_overrides_enabled: true,
        }
    }
}

impl AppState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_db(mut self, db: PgPool) -> Self {
        self.db = Some(db);
        self
    }

    pub fn with_snapshot(mut self, snapshot: SnapshotStore) -> Self {
        self.snapshot = snapshot;
        self
    }

    pub fn with_events(mut self, events: EventSender) -> Self {
        self.events = Some(events);
        self
    }

    pub fn with_leader(mut self, leader: LeaderHandle) -> Self {
        self.leader = leader;
        self
    }

    pub fn with_image_store(mut self, image_store: Arc<InMemoryStore>) -> Self {
        self.image_store = Some(image_store);
        self
    }

    pub fn with_decisions(mut self, flags: DecisionFlags) -> Self {
        self.decisions = flags;
        self
    }

    pub fn with_admin_ui(mut self, admin_ui: AdminUiConfig) -> Self {
        self.admin_ui = admin_ui;
        self
    }

    pub fn with_jwt_verifier(mut self, verifier: JwtVerifier) -> Self {
        self.jwt_verifier = verifier;
        self
    }
}
