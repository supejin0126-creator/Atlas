//! Structured logging bootstrap using `tracing`.
//!
//! Privacy invariant (spec.md 17.4): never emit raw user file contents, personal
//! notes, vocabulary memos, or unredacted sensitive payloads into log records.
//! Use [`crate::security::Redacted`] and structural IDs/counters instead.

use tracing_subscriber::EnvFilter;

use crate::config::LogConfig;
use crate::error::{AtlasError, AtlasResult};

/// Initializes the global `tracing` subscriber according to [`LogConfig`].
///
/// Safe to call multiple times (e.g., across unit tests): if a global subscriber
/// is already installed, this returns `Ok(())` without panicking.
pub fn init_logging(config: &LogConfig) -> AtlasResult<()> {
    if !config.redact_user_content {
        return Err(AtlasError::Config(
            "logging.redact_user_content must remain true (spec.md 17.4)".to_owned(),
        ));
    }

    let filter = EnvFilter::try_new(&config.level).map_err(|e| {
        AtlasError::Config(format!("invalid tracing filter '{}': {e}", config.level))
    })?;

    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(config.include_targets)
        .finish();

    // Ignore SetGlobalDefaultError when tests or host app already installed a subscriber.
    let _ = tracing::subscriber::set_global_default(subscriber);
    Ok(())
}
