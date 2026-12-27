use std::path::Path;

use figment::providers::{Env, Format, Yaml};
use figment::Figment;
use serde::Deserialize;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("reading {path}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("config interpolation pattern")]
    Pattern(#[source] regex::Error),
    #[error(
        "config interpolation: {} unresolved variable(s) without default: {}",
        .0.len(),
        .0.join(", ")
    )]
    Unresolved(Vec<String>),
    #[error("loading knievel config")]
    Load(#[source] Box<figment::Error>),
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct Config {
    #[serde(default)]
    pub api: ApiConfig,
    #[serde(default)]
    pub database: DatabaseConfig,
    #[serde(default)]
    pub logging: LoggingConfig,
    #[serde(default)]
    pub tracing: TracingConfig,
    #[serde(default)]
    pub errors: ErrorsConfig,
    #[serde(default)]
    pub events: EventsConfig,
    #[serde(default)]
    pub decisions: DecisionsConfig,
    #[serde(default)]
    pub partitions: PartitionsConfig,
    #[serde(default)]
    pub admin_ui: AdminUiConfig,
    #[serde(default)]
    pub auth: AuthConfig,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct AuthConfig {
    #[serde(default)]
    pub jwt: JwtConfig,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct JwtConfig {
    #[serde(default)]
    pub issuers: Vec<JwtIssuerConfig>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct JwtIssuerConfig {
    pub issuer: String,
    pub audience: String,
    #[serde(default = "default_jwt_algorithms")]
    pub algorithms: Vec<String>,
    #[serde(default)]
    pub jwks_url: String,
    #[serde(default = "default_jwt_claim")]
    pub claim: String,
    #[serde(default)]
    pub claim_mapping: ClaimMappingConfig,
}

fn default_jwt_algorithms() -> Vec<String> {
    vec!["RS256".into(), "ES256".into()]
}

fn default_jwt_claim() -> String {
    "knievel".into()
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct ClaimMappingConfig {
    #[serde(default)]
    pub rules: Vec<ClaimMappingRule>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct ClaimMappingRule {
    #[serde(rename = "match")]
    pub match_claims: std::collections::BTreeMap<String, String>,
    pub principal: ClaimPrincipal,
}

#[derive(Deserialize, Debug, Clone)]
pub struct ClaimPrincipal {
    pub scope: String,
    pub org_id: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub role: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct ApiConfig {
    pub bind_addr: String,
    pub public_base_url: String,
    #[serde(default = "default_shutdown_drain")]
    pub shutdown_drain_timeout_secs: u64,
    #[serde(default = "default_shutdown_total")]
    pub shutdown_total_timeout_secs: u64,
    #[serde(default)]
    pub allowed_origins: Vec<String>,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            bind_addr: "0.0.0.0:8080".into(),
            public_base_url: "http://localhost:8080".into(),
            shutdown_drain_timeout_secs: default_shutdown_drain(),
            shutdown_total_timeout_secs: default_shutdown_total(),
            allowed_origins: Vec::new(),
        }
    }
}

fn default_shutdown_drain() -> u64 {
    30
}
fn default_shutdown_total() -> u64 {
    60
}

#[derive(Deserialize, Debug, Clone)]
pub struct DatabaseConfig {
    pub url: Option<String>,
    #[serde(default = "default_schema")]
    pub schema: String,
    #[serde(default = "default_max_connections")]
    pub max_connections: u32,
    #[serde(default)]
    pub auto_migrate: bool,
    #[serde(default = "default_db_required")]
    pub required: bool,
    #[serde(default)]
    pub connect_retry: ConnectRetryConfig,
}

#[derive(Deserialize, Debug, Clone)]
pub struct ConnectRetryConfig {
    #[serde(default = "default_retry_attempts")]
    pub attempts: u32,
    #[serde(default = "default_retry_initial_backoff_ms")]
    pub initial_backoff_ms: u64,
    #[serde(default = "default_retry_max_backoff_ms")]
    pub max_backoff_ms: u64,
}

impl Default for ConnectRetryConfig {
    fn default() -> Self {
        Self {
            attempts: default_retry_attempts(),
            initial_backoff_ms: default_retry_initial_backoff_ms(),
            max_backoff_ms: default_retry_max_backoff_ms(),
        }
    }
}

fn default_retry_attempts() -> u32 {
    5
}
fn default_retry_initial_backoff_ms() -> u64 {
    1_000
}
fn default_retry_max_backoff_ms() -> u64 {
    16_000
}

fn default_db_required() -> bool {
    true
}

// `#[derive(Default)]` would leave `schema` empty when the whole `database` section is missing.
impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            url: None,
            schema: default_schema(),
            max_connections: default_max_connections(),
            auto_migrate: false,
            required: false,
            connect_retry: ConnectRetryConfig::default(),
        }
    }
}

fn default_schema() -> String {
    "knievel".into()
}
fn default_max_connections() -> u32 {
    8
}

#[derive(Deserialize, Debug, Clone)]
pub struct LoggingConfig {
    #[serde(default = "default_log_level")]
    pub level: String,
    #[serde(default = "default_log_format")]
    pub format: String,
    #[serde(default = "default_request_log_enabled")]
    pub request_log_enabled: bool,
    #[serde(default = "default_request_log_skip_paths")]
    pub request_log_skip_paths: Vec<String>,
    #[serde(default = "default_request_log_slow_ms")]
    pub request_log_slow_ms: u64,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: default_log_level(),
            format: default_log_format(),
            request_log_enabled: default_request_log_enabled(),
            request_log_skip_paths: default_request_log_skip_paths(),
            request_log_slow_ms: default_request_log_slow_ms(),
        }
    }
}

fn default_log_level() -> String {
    "info".into()
}
fn default_log_format() -> String {
    "json".into()
}
fn default_request_log_enabled() -> bool {
    true
}
fn default_request_log_skip_paths() -> Vec<String> {
    vec!["/healthz".into(), "/readyz".into()]
}
fn default_request_log_slow_ms() -> u64 {
    1000
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct TracingConfig {
    #[serde(default)]
    pub otel: OtelConfig,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct OtelConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub service_name: Option<String>,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct ErrorsConfig {
    #[serde(default)]
    pub sentry: SentryConfig,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct SentryConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub dsn: Option<String>,
    #[serde(default)]
    pub environment: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct EventsConfig {
    #[serde(default = "default_events_capacity")]
    pub channel_capacity: usize,
}

impl Default for EventsConfig {
    fn default() -> Self {
        Self {
            channel_capacity: default_events_capacity(),
        }
    }
}

fn default_events_capacity() -> usize {
    crate::events::DEFAULT_CAPACITY
}

#[derive(Deserialize, Debug, Clone)]
pub struct DecisionsConfig {
    #[serde(default = "default_force_overrides_enabled")]
    pub force_overrides_enabled: bool,
}

impl Default for DecisionsConfig {
    fn default() -> Self {
        Self {
            force_overrides_enabled: default_force_overrides_enabled(),
        }
    }
}

fn default_force_overrides_enabled() -> bool {
    true
}

#[derive(Deserialize, Debug, Clone)]
pub struct PartitionsConfig {
    #[serde(default = "default_retention_days")]
    pub retention_days: i64,
}

impl Default for PartitionsConfig {
    fn default() -> Self {
        Self {
            retention_days: default_retention_days(),
        }
    }
}

fn default_retention_days() -> i64 {
    crate::partitions::RETENTION_DAYS_DEFAULT
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct AdminUiConfig {
    #[serde(default)]
    pub static_dir: Option<String>,
    #[serde(default)]
    pub oidc: AdminUiOidcConfig,
}

#[derive(Deserialize, Debug, Clone)]
pub struct AdminUiOidcConfig {
    #[serde(default)]
    pub issuer: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default = "default_oidc_scopes")]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub require_oidc: bool,
}

impl Default for AdminUiOidcConfig {
    fn default() -> Self {
        Self {
            issuer: None,
            client_id: None,
            scopes: default_oidc_scopes(),
            require_oidc: false,
        }
    }
}

fn default_oidc_scopes() -> Vec<String> {
    vec!["openid".into(), "profile".into(), "knievel".into()]
}

pub fn load() -> Result<Config, ConfigError> {
    let path =
        std::env::var("KNIEVEL_CONFIG").unwrap_or_else(|_| "/etc/knievel/config.yaml".into());

    let mut figment = Figment::new();

    if Path::new(&path).exists() {
        let raw = std::fs::read_to_string(&path).map_err(|source| ConfigError::Read {
            path: path.clone(),
            source,
        })?;
        let resolved = interpolate_env(&raw)?;
        figment = figment.merge(Yaml::string(&resolved));
    }

    figment = figment.merge(Env::prefixed("KNIEVEL_").split("__"));

    figment
        .extract()
        .map_err(|e| ConfigError::Load(Box::new(e)))
}

pub(crate) fn interpolate_env(input: &str) -> Result<String, ConfigError> {
    use regex::Regex;
    let re = Regex::new(r"\$\{([A-Z_][A-Z0-9_]*)(?::([^}]*))?\}").map_err(ConfigError::Pattern)?;

    let mut out = String::with_capacity(input.len());
    let mut errors: Vec<String> = Vec::new();
    let mut last = 0;
    for m in re.captures_iter(input) {
        let (Some(mat), Some(var)) = (m.get(0), m.get(1)) else {
            continue;
        };
        out.push_str(&input[last..mat.start()]);
        let var = var.as_str();
        let default = m.get(2).map(|x| x.as_str());
        match std::env::var(var) {
            Ok(v) => out.push_str(&v),
            Err(_) => match default {
                Some(d) => out.push_str(d),
                None => errors.push(var.to_string()),
            },
        }
        last = mat.end();
    }
    out.push_str(&input[last..]);

    if !errors.is_empty() {
        return Err(ConfigError::Unresolved(errors));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_env<F: FnOnce()>(pairs: &[(&str, &str)], f: F) {
        for (k, v) in pairs {
            std::env::set_var(k, v);
        }
        f();
        for (k, _) in pairs {
            std::env::remove_var(k);
        }
    }

    #[test]
    fn interpolate_basic_substitution() {
        with_env(&[("KNV_HOST", "db.example")], || {
            let out = interpolate_env("host: ${KNV_HOST}").unwrap();
            assert_eq!(out, "host: db.example");
        });
    }

    #[test]
    fn interpolate_default_when_unset() {
        let out = interpolate_env("host: ${KNV_NOT_SET:fallback}").unwrap();
        assert_eq!(out, "host: fallback");
    }

    #[test]
    fn interpolate_default_can_be_empty() {
        let out = interpolate_env("dsn: ${KNV_UNSET:}").unwrap();
        assert_eq!(out, "dsn: ");
    }

    #[test]
    fn interpolate_unset_with_no_default_errors() {
        let err = interpolate_env("host: ${KNV_REQUIRED}").unwrap_err();
        assert!(matches!(err, ConfigError::Unresolved(names) if names == ["KNV_REQUIRED"]));
    }

    #[test]
    fn interpolate_collects_all_unset_in_one_error() {
        let err = interpolate_env("a: ${KNV_A}\nb: ${KNV_B}").unwrap_err();
        assert!(matches!(err, ConfigError::Unresolved(names) if names == ["KNV_A", "KNV_B"]));
    }

    #[test]
    fn defaults_when_no_file_or_env() {
        std::env::remove_var("KNIEVEL_CONFIG");
        std::env::set_var("KNIEVEL_CONFIG", "/nonexistent/path/knievel.yaml");
        let cfg = load().unwrap();
        assert_eq!(cfg.api.bind_addr, "0.0.0.0:8080");
        assert!(cfg.api.allowed_origins.is_empty());
        assert_eq!(cfg.logging.level, "info");
        assert_eq!(cfg.logging.format, "json");
        assert_eq!(cfg.database.schema, "knievel");
        assert_eq!(cfg.database.max_connections, 8);
        assert!(cfg.database.url.is_none());
        std::env::remove_var("KNIEVEL_CONFIG");
    }

    #[test]
    fn allowed_origins_parses_from_yaml() {
        let yaml = r#"
api:
  bind_addr: 0.0.0.0:9000
  public_base_url: http://localhost:9000
  allowed_origins:
    - http://localhost:5173
    - https://admin.example.com
"#;
        let cfg: Config = Figment::new().merge(Yaml::string(yaml)).extract().unwrap();
        assert_eq!(
            cfg.api.allowed_origins,
            vec![
                "http://localhost:5173".to_string(),
                "https://admin.example.com".to_string(),
            ],
        );
    }
}
