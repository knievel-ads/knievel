use std::process::ExitCode;

use knievel::error::error_chain;
use knievel::{config, observability, server};

#[derive(Debug, thiserror::Error)]
enum StartError {
    #[error(transparent)]
    Config(#[from] config::ConfigError),
    #[error(transparent)]
    Observability(#[from] observability::ObservabilityError),
}

fn start() -> Result<config::Config, StartError> {
    let cfg = config::load()?;
    observability::init(&cfg)?;
    Ok(cfg)
}

#[tokio::main]
async fn main() -> ExitCode {
    let cfg = match start() {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("Error: {}", error_chain(&e));
            return ExitCode::FAILURE;
        }
    };

    tracing::info!(
        bind_addr = %cfg.api.bind_addr,
        log_level = %cfg.logging.level,
        log_format = %cfg.logging.format,
        "knievel boot"
    );

    if let Err(e) = server::run(cfg).await {
        tracing::error!(
            error_chain = %error_chain(&e),
            "knievel exited with a fatal error"
        );
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
