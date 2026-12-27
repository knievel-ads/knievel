//! Observability bootstrap: tracing subscriber, OTel exporter
//! init, Sentry init.
//!
//! Phase 2.2 lands the tracing subscriber (JSON or compact). OTel
//! and Sentry are stubbed today: their `enabled` config flags are
//! honored but no exporter is wired. Real OTel + Sentry land
//! alongside the first calls that benefit from them in Phase 3+.
//!
//! Spec ref: `REQUIREMENTS.md` § 10.2, § 10.3, § 10.4.

use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::{SubscriberInitExt, TryInitError};
use tracing_subscriber::{fmt, EnvFilter};

use crate::config::Config;

#[derive(Debug, thiserror::Error)]
pub enum ObservabilityError {
    #[error("logging.level '{level}' is not a valid EnvFilter directive")]
    Filter {
        level: String,
        source: tracing_subscriber::filter::ParseError,
    },
    #[error("tracing init failed")]
    Init(#[source] TryInitError),
    #[error("unsupported logging.format: '{0}' (expected json | compact | text)")]
    UnsupportedFormat(String),
}

pub fn init(cfg: &Config) -> Result<(), ObservabilityError> {
    let filter =
        EnvFilter::try_new(&cfg.logging.level).map_err(|source| ObservabilityError::Filter {
            level: cfg.logging.level.clone(),
            source,
        })?;

    match cfg.logging.format.as_str() {
        "json" => {
            let layer = fmt::layer()
                .json()
                .with_current_span(true)
                .with_span_list(true)
                .flatten_event(true);
            tracing_subscriber::registry()
                .with(filter)
                .with(layer)
                .try_init()
                .map_err(ObservabilityError::Init)?;
        }
        "compact" | "text" => {
            let layer = fmt::layer().compact();
            tracing_subscriber::registry()
                .with(filter)
                .with(layer)
                .try_init()
                .map_err(ObservabilityError::Init)?;
        }
        other => return Err(ObservabilityError::UnsupportedFormat(other.to_string())),
    }

    if cfg.tracing.otel.enabled {
        // Phase 3+ wires OTLP exporter via opentelemetry-otlp +
        // tracing-opentelemetry (REQUIREMENTS.md § 10.3).
        tracing::info!(
            endpoint = cfg.tracing.otel.endpoint.as_deref().unwrap_or("<unset>"),
            "OTel enabled in config; exporter wiring deferred to Phase 3+"
        );
    }

    if cfg.errors.sentry.enabled {
        // Phase 3+ wires sentry crate + sentry-tower middleware
        // (REQUIREMENTS.md § 10.4).
        tracing::info!(
            environment = cfg
                .errors
                .sentry
                .environment
                .as_deref()
                .unwrap_or("<unset>"),
            "Sentry enabled in config; SDK init deferred to Phase 3+"
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_format() {
        let mut cfg = Config::default();
        cfg.logging.format = "yaml".into();
        let err = init(&cfg).unwrap_err();
        assert!(matches!(err, ObservabilityError::UnsupportedFormat(format) if format == "yaml"));
    }

    #[test]
    fn rejects_invalid_filter_directive() {
        let mut cfg = Config::default();
        // `knievel=POTATO` parses as a directive but POTATO is not
        // a valid level — EnvFilter::try_new returns Err.
        cfg.logging.level = "knievel=POTATO".into();
        let err = init(&cfg).unwrap_err();
        assert!(matches!(err, ObservabilityError::Filter { .. }), "{err}");
    }

    // We can't unit-test successful init without owning the global
    // dispatcher for the rest of the test process; it's exercised
    // by the binary at runtime and in the acceptance suite.
}
