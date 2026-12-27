use std::error::Error;
use std::net::SocketAddr;
use std::str::FromStr;
use std::time::Duration;

use poem::endpoint::StaticFilesEndpoint;
use poem::get;
use poem::http::Method;
use poem::listener::TcpListener;
use poem::middleware::Cors;
use poem::{EndpointExt, Route, Server};
use poem_openapi::{OpenApiService, ServerObject};
use tokio::task::{JoinHandle, JoinSet};

use std::sync::Arc;

use crate::ad_library::AdLibraryApi;
use crate::admin_ui;
use crate::ads::AdsApi;
use crate::advertisers::AdvertisersApi;
use crate::campaigns::CampaignsApi;
use crate::config::Config;
use crate::creative_templates::CreativeTemplatesApi;
use crate::creatives::CreativesApi;
use crate::decisions::{DecisionsApi, ExplainApi};
use crate::error::{causes, error_chain, DbError};
use crate::events;
use crate::flights::FlightsApi;
use crate::image_upload::InMemoryStore;
use crate::leader::{self, LeaderHandle};
use crate::migrate::MigrateError;
use crate::orgs::OrgApi;
use crate::partitions;
use crate::request_log::{RequestLog, RequestLogConfig};
use crate::rollup;
use crate::sites::SitesApi;
use crate::state::{AppState, DecisionFlags};
use crate::system::SystemApi;
use crate::taxonomy::TaxonomyApi;
use crate::tokens::TokensApi;
use crate::whoami::WhoamiApi;
use crate::zones::ZonesApi;

#[derive(Debug, thiserror::Error)]
pub enum BootError {
    #[error("invalid api.bind_addr: {addr}")]
    BindAddr {
        addr: String,
        source: std::net::AddrParseError,
    },
    #[error("server error")]
    Serve(#[source] std::io::Error),
    #[error("database.required = true but database.url is not configured")]
    DatabaseUrlMissing,
    #[error("DB connect exhausted retries")]
    ConnectExhausted(#[source] Option<DbError>),
    #[error("auto_migrate failed")]
    Migrate(#[source] MigrateError),
}

#[derive(Default)]
pub struct Background {
    flusher: Option<JoinHandle<()>>,
    loops: JoinSet<()>,
}

impl Background {
    async fn shut_down(mut self, flush_budget: Duration) {
        if let Some(flusher) = self.flusher.take() {
            match tokio::time::timeout(flush_budget, flusher).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::error!(error = %e, "event flusher stopped early"),
                Err(e) => tracing::warn!(error = %e, "event flusher ran out of shutdown budget"),
            }
        }
        self.loops.shutdown().await;
    }
}

pub async fn run(cfg: Config) -> Result<(), BootError> {
    let addr = SocketAddr::from_str(&cfg.api.bind_addr).map_err(|source| BootError::BindAddr {
        addr: cfg.api.bind_addr.clone(),
        source,
    })?;

    let (state, background) = build_state(&cfg).await?;
    let r = routes();
    let r = mount_admin_ui(r, cfg.admin_ui.static_dir.as_deref());
    let routes = r.data(state);

    let app: poem::endpoint::BoxEndpoint<'static> = match cors_layer(&cfg) {
        Some(cors) => {
            tracing::info!(
                origins = ?cfg.api.allowed_origins,
                "CORS enabled"
            );
            routes.with(cors).boxed()
        }
        None => routes.boxed(),
    };

    // Installed outside CORS, so the logged latency includes the preflight.
    let app: poem::endpoint::BoxEndpoint<'static> = if cfg.logging.request_log_enabled {
        let mw = RequestLog::new(RequestLogConfig {
            skip_paths: std::sync::Arc::new(cfg.logging.request_log_skip_paths.clone()),
            slow_ms: cfg.logging.request_log_slow_ms,
        });
        tracing::info!(
            skip_paths = ?cfg.logging.request_log_skip_paths,
            slow_ms = cfg.logging.request_log_slow_ms,
            "request logging enabled"
        );
        app.with(mw).boxed()
    } else {
        tracing::info!("request logging disabled (logging.request_log_enabled = false)");
        app
    };

    tracing::info!(
        addr = %addr,
        drain_timeout_secs = cfg.api.shutdown_drain_timeout_secs,
        total_timeout_secs = cfg.api.shutdown_total_timeout_secs,
        "knievel listening"
    );

    Server::new(TcpListener::bind(addr))
        .run_with_graceful_shutdown(
            app,
            shutdown_signal(),
            Some(Duration::from_secs(cfg.api.shutdown_drain_timeout_secs)),
        )
        .await
        .map_err(BootError::Serve)?;
    let flush_budget = cfg
        .api
        .shutdown_total_timeout_secs
        .saturating_sub(cfg.api.shutdown_drain_timeout_secs);
    background
        .shut_down(Duration::from_secs(flush_budget))
        .await;

    tracing::info!("knievel exited cleanly");
    Ok(())
}

// Credentials stay off because the admin UI sends a bearer header, and allowing cookies would open
// the API to CSRF.
pub fn cors_layer(cfg: &Config) -> Option<Cors> {
    if cfg.api.allowed_origins.is_empty() {
        return None;
    }
    let cors = Cors::new()
        .allow_origins(cfg.api.allowed_origins.iter().map(String::as_str))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            "authorization",
            "content-type",
            "idempotency-key",
            "if-match",
            "x-request-id",
        ])
        .expose_headers(["etag", "location", "x-request-id", "x-idempotency-replayed"])
        .allow_credentials(false)
        .max_age(600);
    Some(cors)
}

pub fn routes() -> Route {
    let api = OpenApiService::new(
        (
            SystemApi,
            WhoamiApi,
            OrgApi,
            TokensApi,
            AdLibraryApi,
            AdvertisersApi,
            CampaignsApi,
            FlightsApi,
            CreativesApi,
            CreativeTemplatesApi,
            AdsApi,
            SitesApi,
            ZonesApi,
            TaxonomyApi,
            DecisionsApi,
            ExplainApi,
        ),
        "knievel",
        env!("CARGO_PKG_VERSION"),
    )
    .server(
        ServerObject::new(crate::DEFAULT_OPENAPI_SERVER_URL)
            .description(crate::DEFAULT_OPENAPI_SERVER_DESCRIPTION),
    );
    let spec = api.spec_endpoint();

    Route::new()
        .nest("/", api)
        .at("/openapi.json", spec)
        // Registered before the static mount, so a `config.json` in the bundle can't shadow it.
        .at("/admin/config.json", get(admin_ui::config_json))
        // Unauthenticated because the signature in the URL is the authorization.
        .at("/e/i/:signed", get(crate::event_endpoints::impression))
        .at("/e/c/:signed", get(crate::event_endpoints::click))
}

pub fn mount_admin_ui(route: Route, static_dir: Option<&str>) -> Route {
    match static_dir {
        Some(dir) if !dir.is_empty() => {
            tracing::info!(static_dir = %dir, "mounting admin UI at /admin/");
            route.nest(
                "/admin",
                StaticFilesEndpoint::new(dir)
                    .index_file("index.html")
                    .fallback_to_index(),
            )
        }
        _ => route,
    }
}

fn sqlstate(error: &(dyn Error + 'static)) -> Option<String> {
    causes(error)
        .filter_map(|cause| cause.downcast_ref::<sqlx::Error>())
        .find_map(|e| e.as_database_error()?.code().map(|code| code.into_owned()))
}

fn operator_hint_for_connect_sqlstate(code: &str) -> Option<&'static str> {
    match code {
        "28000" => Some(
            "sqlstate 28000 — role or authentication method rejected. \
             Check KNIEVEL_DATABASE__URL and the pg_hba.conf entry for this role.",
        ),
        "28P01" => Some(
            "sqlstate 28P01 — password did not match. \
             KNIEVEL_DATABASE__URL's password likely doesn't match the secret value. \
             Check the database secret's password key.",
        ),
        "3D000" => Some(
            "sqlstate 3D000 — database does not exist. \
             Check the database name in KNIEVEL_DATABASE__URL. \
             The database must be created before knievel starts.",
        ),
        _ => None,
    }
}

fn operator_hint_for_migrate_sqlstate(code: &str) -> Option<&'static str> {
    match code {
        "42501" => Some(
            "sqlstate 42501 — the role lacks a required privilege. \
             The database role likely needs CREATE on the knievel schema \
             or CONNECT on the database. Pre-create the schema or grant the privilege.",
        ),
        _ => None,
    }
}

pub async fn build_state(cfg: &Config) -> Result<(AppState, Background), BootError> {
    let jwt_verifier = crate::auth::jwt::JwtVerifier::new(cfg.auth.jwt.issuers.clone());
    if jwt_verifier.is_enabled() {
        tracing::info!(
            issuer_count = jwt_verifier.policies().len(),
            "JWT bearer verification enabled"
        );
    }

    let base_state = AppState::new()
        .with_decisions(DecisionFlags {
            force_overrides_enabled: cfg.decisions.force_overrides_enabled,
        })
        .with_admin_ui(cfg.admin_ui.clone())
        .with_jwt_verifier(jwt_verifier)
        .with_image_store(Arc::new(InMemoryStore::default()));

    let Some(url) = &cfg.database.url else {
        if cfg.database.required {
            tracing::error!(
                "database.required = true but database.url is not set; \
                 knievel cannot start. Set KNIEVEL_DATABASE__URL or \
                 database.url in the config file."
            );
            return Err(BootError::DatabaseUrlMissing);
        }
        tracing::warn!("running without a database; project-scoped endpoints will 503");
        tracing::info!(
            db = "none",
            schema = "n/a",
            jwt_issuers = cfg.auth.jwt.issuers.len(),
            image_store = "in_memory",
            "knievel boot ready"
        );
        return Ok((base_state, Background::default()));
    };

    let retry = &cfg.database.connect_retry;
    let mut last_err = None;
    let mut backoff_ms = retry.initial_backoff_ms;

    for attempt in 1..=retry.attempts {
        match connect_pool(url, cfg.database.max_connections).await {
            Ok(pool) => {
                tracing::info!(attempt, "connected to Postgres");
                return finish_state_with_pool(base_state, pool, cfg).await;
            }
            Err(e) => {
                let chain = error_chain(&e);
                if attempt < retry.attempts {
                    tracing::warn!(
                        attempt,
                        max_attempts = retry.attempts,
                        backoff_ms,
                        error_chain = %chain,
                        "DB connect failed; will retry"
                    );
                    tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                    backoff_ms = (backoff_ms * 2).min(retry.max_backoff_ms);
                }
                last_err = Some(e);
            }
        }
    }

    let exhausted = BootError::ConnectExhausted(last_err);
    let chain = causes(&exhausted)
        .skip(1)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ");
    let hint = sqlstate(&exhausted)
        .and_then(|code| operator_hint_for_connect_sqlstate(&code))
        .map(|h| format!("  hint: {h}"))
        .unwrap_or_default();
    tracing::error!(
        attempts = retry.attempts,
        error_chain = %chain,
        "DB connect exhausted retries.{hint}"
    );
    Err(exhausted)
}

async fn finish_state_with_pool(
    base_state: AppState,
    pool: sqlx::PgPool,
    cfg: &Config,
) -> Result<(AppState, Background), BootError> {
    let schema_status;
    if cfg.database.auto_migrate {
        match crate::migrate::run(&pool).await {
            Ok(()) => {
                tracing::info!("auto_migrate: migrations applied");
                schema_status = "migrated";
            }
            Err(e) => {
                let chain = error_chain(&e);
                let hint = sqlstate(&e)
                    .and_then(|code| operator_hint_for_migrate_sqlstate(&code))
                    .map(|h| format!("  hint: {h}"))
                    .unwrap_or_default();
                tracing::error!(error_chain = %chain, "auto_migrate failed.{hint}");
                return Err(BootError::Migrate(e));
            }
        }
    } else {
        schema_status = "skipped";
    }

    let (sender, flusher) = events::spawn(pool.clone(), cfg.events.channel_capacity);
    let leader_handle = LeaderHandle::new();
    let mut loops = JoinSet::new();
    loops.spawn(leader::run(pool.clone(), leader_handle.clone()));
    loops.spawn(partitions::run(
        pool.clone(),
        leader_handle.clone(),
        cfg.partitions.retention_days,
    ));
    loops.spawn(rollup::run(pool.clone(), leader_handle.clone()));

    // Every instance serves decisions from its own snapshot, so the loader isn't tied to the
    // leader.
    let snapshot_store = crate::snapshot::SnapshotStore::empty();
    loops.spawn(crate::snapshot::run_loader(
        pool.clone(),
        snapshot_store.clone(),
        crate::snapshot::load_snapshot,
    ));

    tracing::info!(
        db = "connected",
        schema = schema_status,
        jwt_issuers = cfg.auth.jwt.issuers.len(),
        image_store = "in_memory",
        events = "on",
        leader = "follower",
        snapshot = "loading",
        "knievel boot ready"
    );

    let state = base_state
        .with_db(pool)
        .with_events(sender)
        .with_leader(leader_handle)
        .with_snapshot(snapshot_store);
    let background = Background {
        flusher: Some(flusher),
        loops,
    };
    Ok((state, background))
}

// The `search_path` puts sqlx's `_sqlx_migrations` table in the `knievel` schema.
async fn connect_pool(url: &str, max_connections: u32) -> Result<sqlx::PgPool, DbError> {
    use sqlx::postgres::PgPoolOptions;
    PgPoolOptions::new()
        .max_connections(max_connections)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET search_path TO knievel, public")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect(url)
        .await
        .map_err(|e| DbError::during("connect", e))
}

async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = match signal(SignalKind::terminate()) {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(error = %e, "failed to install SIGTERM handler");
            return;
        }
    };
    let mut int = match signal(SignalKind::interrupt()) {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(error = %e, "failed to install SIGINT handler");
            return;
        }
    };
    tokio::select! {
        _ = term.recv() => tracing::info!("received SIGTERM"),
        _ = int.recv()  => tracing::info!("received SIGINT"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operator_hint_known_codes() {
        assert!(operator_hint_for_connect_sqlstate("28P01").is_some());
        assert!(operator_hint_for_connect_sqlstate("28000").is_some());
        assert!(operator_hint_for_connect_sqlstate("3D000").is_some());
        assert!(operator_hint_for_migrate_sqlstate("42501").is_some());
    }

    #[test]
    fn operator_hint_unknown_code_returns_none() {
        assert!(operator_hint_for_connect_sqlstate("00000").is_none());
        assert!(operator_hint_for_migrate_sqlstate("00000").is_none());
    }

    #[tokio::test]
    async fn build_state_bogus_url_returns_err() {
        use crate::config::{ConnectRetryConfig, DatabaseConfig};
        let cfg = Config {
            database: DatabaseConfig {
                url: Some("postgres://bad:bad@127.0.0.1:1/no_such_db".into()),
                required: true,
                auto_migrate: false,
                connect_retry: ConnectRetryConfig {
                    attempts: 1,
                    initial_backoff_ms: 0,
                    max_backoff_ms: 0,
                },
                ..DatabaseConfig::default()
            },
            ..Config::default()
        };
        let result = build_state(&cfg).await;
        assert!(result.is_err(), "expected Err from bogus DB url");
    }

    #[tokio::test]
    async fn build_state_no_url_required_false_ok() {
        let cfg = Config::default();
        let result = build_state(&cfg).await;
        assert!(
            result.is_ok(),
            "expected Ok for no-DB required=false config"
        );
        assert!(result.unwrap().0.db.is_none());
    }

    #[tokio::test]
    async fn build_state_no_url_required_true_err() {
        use crate::config::DatabaseConfig;
        let cfg = Config {
            database: DatabaseConfig {
                required: true,
                url: None,
                ..DatabaseConfig::default()
            },
            ..Config::default()
        };
        let result = build_state(&cfg).await;
        assert!(
            result.is_err(),
            "expected Err when required=true but url unset"
        );
    }
}
