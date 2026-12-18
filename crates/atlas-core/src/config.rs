//! Application configuration and platform-aware defaults for Atlas.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AtlasError, AtlasResult};

/// Target operating system supported by Atlas v0.1.0 (spec.md Section 1.1 & 13.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlatformKind {
    /// Microsoft Windows desktop.
    Windows,
    /// Linux desktop.
    Linux,
    /// Android mobile.
    Android,
}

impl PlatformKind {
    /// Detects the compiled target platform.
    #[must_use]
    pub const fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "android")]
        {
            Self::Android
        }
        #[cfg(not(any(target_os = "windows", target_os = "android")))]
        {
            Self::Linux
        }
    }

    /// Returns true if the platform is a mobile environment.
    #[must_use]
    pub const fn is_mobile(self) -> bool {
        matches!(self, Self::Android)
    }
}

/// Primary file-manager UI layout mode (spec.md Section 7.2 & 13.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiLayoutMode {
    /// Single-pane desktop explorer with tree, list, breadcrumbs, and preview.
    DesktopExplorer,
    /// Side-by-side desktop dual-panel file manager.
    DesktopDualPanel,
    /// Mobile-optimized single-panel interface (mandatory on Android).
    MobileSinglePanel,
}

impl UiLayoutMode {
    /// Returns the default UI mode for a given platform.
    #[must_use]
    pub const fn default_for(platform: PlatformKind) -> Self {
        match platform {
            PlatformKind::Windows | PlatformKind::Linux => Self::DesktopExplorer,
            PlatformKind::Android => Self::MobileSinglePanel,
        }
    }
}

/// Bounded resource limits for background tasks, indexing, and audio (spec.md 8.5, 11.5, 17.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceLimits {
    /// Maximum number of concurrently running scheduled background tasks.
    pub max_concurrent_tasks: usize,
    /// Maximum file size eligible for automatic content extraction (in bytes).
    pub max_file_size_bytes: u64,
    /// Maximum number of soundboard voices playing simultaneously.
    pub max_concurrent_sounds: usize,
    /// Soft memory budget for background operations (in MiB).
    pub max_memory_mb: usize,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_concurrent_tasks: 4,
            max_file_size_bytes: 100 * 1024 * 1024, // 100 MiB
            max_concurrent_sounds: 8,
            max_memory_mb: 512,
        }
    }
}

/// Logging configuration enforcing privacy-safe diagnostics (spec.md Section 17.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogConfig {
    /// Tracing filter directive (e.g. `"info"`, `"debug"`, `"atlas_core=debug,warn"`).
    pub level: String,
    /// Whether to display Rust module targets in log lines.
    pub include_targets: bool,
    /// Mandatory privacy guard: sensitive user content must remain redacted.
    pub redact_user_content: bool,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            level: "info".to_owned(),
            include_targets: true,
            redact_user_content: true,
        }
    }
}

/// Top-level Local-First application configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    /// Semantic version of Atlas.
    pub app_version: String,
    /// Root local directory for Atlas-managed internal data.
    pub data_dir: PathBuf,
    /// Local SQLite database file path.
    pub database_path: PathBuf,
    /// Local directory for database and library backups.
    pub backup_dir: PathBuf,
    /// Local directory for copied soundboard audio assets.
    pub sound_library_dir: PathBuf,
    /// Local directory for Tantivy full-text search index data.
    pub search_index_dir: PathBuf,
    /// Target platform kind.
    pub platform: PlatformKind,
    /// Active file manager layout mode.
    pub ui_mode: UiLayoutMode,
    /// Local-First invariant: core functionality operates strictly offline (spec.md 2.1).
    pub local_only: bool,
    /// AI independence invariant: v0.1.0 ships with AI disabled by default (spec.md 2.2, 16.2).
    pub ai_enabled: bool,
    /// User-configured directories excluded from automatic indexing (spec.md 8.2).
    pub excluded_paths: Vec<PathBuf>,
    /// Resource limits for background concurrency, files, and audio.
    pub resource_limits: ResourceLimits,
    /// Structured logging settings.
    pub logging: LogConfig,
}

impl AppConfig {
    /// Builds a clean local configuration rooted under `data_dir`.
    #[must_use]
    pub fn for_data_dir(data_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        let platform = PlatformKind::current();
        Self {
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            database_path: data_dir.join("atlas.db"),
            backup_dir: data_dir.join("backups"),
            sound_library_dir: data_dir.join("sounds"),
            search_index_dir: data_dir.join("search_index"),
            data_dir,
            platform,
            ui_mode: UiLayoutMode::default_for(platform),
            local_only: true,
            ai_enabled: false,
            excluded_paths: Vec::new(),
            resource_limits: ResourceLimits::default(),
            logging: LogConfig::default(),
        }
    }

    /// Validates configuration invariants before starting Atlas.
    pub fn validate(&self) -> AtlasResult<()> {
        if self.data_dir.as_os_str().is_empty() {
            return Err(AtlasError::Config("data_dir must not be empty".to_owned()));
        }
        if self.database_path.as_os_str().is_empty() {
            return Err(AtlasError::Config(
                "database_path must not be empty".to_owned(),
            ));
        }
        if self.resource_limits.max_concurrent_tasks == 0 {
            return Err(AtlasError::Config(
                "resource_limits.max_concurrent_tasks must be >= 1".to_owned(),
            ));
        }
        if self.resource_limits.max_file_size_bytes == 0 {
            return Err(AtlasError::Config(
                "resource_limits.max_file_size_bytes must be >= 1".to_owned(),
            ));
        }
        if self.resource_limits.max_concurrent_sounds == 0 {
            return Err(AtlasError::Config(
                "resource_limits.max_concurrent_sounds must be >= 1".to_owned(),
            ));
        }
        if self.resource_limits.max_memory_mb == 0 {
            return Err(AtlasError::Config(
                "resource_limits.max_memory_mb must be >= 1".to_owned(),
            ));
        }
        if !self.logging.redact_user_content {
            return Err(AtlasError::Config(
                "logging.redact_user_content cannot be disabled (spec.md 17.4)".to_owned(),
            ));
        }
        if self.platform.is_mobile() && self.ui_mode == UiLayoutMode::DesktopDualPanel {
            return Err(AtlasError::Config(
                "DesktopDualPanel cannot be forced on mobile platforms (spec.md 13.4)".to_owned(),
            ));
        }
        tracing_subscriber::EnvFilter::try_new(&self.logging.level).map_err(|e| {
            AtlasError::Config(format!(
                "invalid logging.level '{}': {e}",
                self.logging.level
            ))
        })?;
        Ok(())
    }

    /// Loads and validates an [`AppConfig`] asynchronously from a JSON file.
    pub async fn load_from_file(path: &Path) -> AtlasResult<Self> {
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|e| AtlasError::io("reading application config file", e))?;
        let config: Self = serde_json::from_slice(&bytes)
            .map_err(|e| AtlasError::Config(format!("invalid config JSON: {e}")))?;
        config.validate()?;
        Ok(config)
    }

    /// Validates and persists this [`AppConfig`] asynchronously using a temp-file swap.
    pub async fn save_to_file(&self, path: &Path) -> AtlasResult<()> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| AtlasError::io("creating config parent directory", e))?;
            }
        }
        let payload = serde_json::to_vec_pretty(self)
            .map_err(|e| AtlasError::Config(format!("failed to serialize config: {e}")))?;

        let tmp_name = format!(".atlas-config-{}.tmp", uuid::Uuid::new_v4());
        let tmp_path = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from(&tmp_name), |p| p.join(&tmp_name));

        tokio::fs::write(&tmp_path, payload)
            .await
            .map_err(|e| AtlasError::io("writing temporary config file", e))?;

        if let Err(rename_err) = tokio::fs::rename(&tmp_path, path).await {
            // On Windows, rename fails if target already exists; swap via sibling backup
            // so the original config is preserved if replacement fails.
            let target_exists = tokio::fs::try_exists(path).await.unwrap_or(false);
            if target_exists {
                let backup_name = format!(".atlas-config-bak-{}.tmp", uuid::Uuid::new_v4());
                let backup_path = path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .map_or_else(|| PathBuf::from(&backup_name), |p| p.join(&backup_name));

                if let Err(bak_err) = tokio::fs::rename(path, &backup_path).await {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err(AtlasError::io("backing up existing config file", bak_err));
                }

                if let Err(retry_err) = tokio::fs::rename(&tmp_path, path).await {
                    // Roll back original config before cleaning up temp file.
                    let _ = tokio::fs::rename(&backup_path, path).await;
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err(AtlasError::io("replacing config file", retry_err));
                }

                let _ = tokio::fs::remove_file(&backup_path).await;
            } else {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err(AtlasError::io("renaming temporary config file", rename_err));
            }
        }
        Ok(())
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self::for_data_dir(PathBuf::from("atlas_data"))
    }
}
