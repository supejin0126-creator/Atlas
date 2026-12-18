//! Atlas Soundboard — local audio library, custom MP3 import, playback controls,
//! concurrency limits, and broken-link detection contracts (spec.md Section 11 & 17.3).

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use atlas_core::{
    AtlasError, AtlasResult, ConsentToken, Module, ModuleContext, ModuleDescriptor, ModuleHealth,
    ModuleId, SoundId,
};

pub mod backup;
pub mod library;
pub mod mp3_probe;
pub mod player;

pub use backup::{
    export_library_manifest, import_library_manifest, load_library_manifest, SoundboardManifest,
    SoundboardRestoreReport, SOUNDBOARD_MANIFEST_VERSION,
};
pub use library::{
    SoundMetadataUpdate, SqliteSoundLibrary, DEFAULT_MAX_SOUND_BYTES, DELETE_SOUND_CONSENT_ACTION,
};
pub use mp3_probe::{
    minimal_silent_mp3_bytes, probe_mp3, probe_mp3_sync, Mp3ProbeInfo, MAX_MP3_FILE_BYTES,
};
pub use player::{ActiveVoiceSnapshot, AudioOutputBackend, HeadlessAudioBackend, SoundboardPlayer};

/// Supported audio container formats in Atlas v0.1.0 (spec.md 11.1 & 11.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioFormat {
    /// MPEG-1/2 Audio Layer III (`.mp3`).
    Mp3,
}

/// How an imported audio asset is stored relative to the original file (spec.md 6.4 & 11.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundImportMode {
    /// Reference original local path without copying (default).
    ReferenceOriginal,
    /// Copy file into Atlas's dedicated local sound library directory.
    CopyToLibrary,
}

/// Health of the backing local audio file (spec.md 11.3 & 11.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundLinkStatus {
    /// Backing audio file exists and is readable.
    Available,
    /// Original file was moved or deleted; UI should display broken-link state.
    MissingSource,
}

/// Concurrency policy for audio playback (spec.md 11.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum PlaybackMode {
    /// Play multiple sounds simultaneously up to a bounded voice limit.
    Concurrent {
        /// Maximum simultaneous active voices (>= 1).
        max_voices: usize,
    },
    /// Stop existing playback before starting a new sound.
    Exclusive,
}

/// Runtime state of a sound playback voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackState {
    /// Stopped / idle.
    Stopped,
    /// Actively playing.
    Playing,
    /// Paused at current position.
    Paused,
}

/// Playback parameters for a single sound trigger (spec.md 11.4).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PlaybackOptions {
    /// Normalized linear volume in `0.0..=1.0`.
    pub volume: f32,
    /// Whether the sound loops continuously until stopped.
    pub loop_enabled: bool,
    /// Initial playback offset in milliseconds.
    pub position_ms: u64,
}

impl Default for PlaybackOptions {
    fn default() -> Self {
        Self {
            volume: 1.0,
            loop_enabled: false,
            position_ms: 0,
        }
    }
}

impl PlaybackOptions {
    /// Validates volume bounds (finite and within `0.0..=1.0`).
    pub fn validate(&self) -> AtlasResult<()> {
        if !self.volume.is_finite() || !(0.0..=1.0).contains(&self.volume) {
            return Err(AtlasError::Validation(
                "sound volume must be a finite value between 0.0 and 1.0".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Registered soundboard library entry (spec.md 11.2 & 11.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoundItem {
    /// Unique sound identifier.
    pub id: SoundId,
    /// User-visible sound title.
    pub name: String,
    /// Backing local file path (referenced or copied).
    pub file_path: PathBuf,
    /// Audio format.
    pub format: AudioFormat,
    /// Import storage mode.
    pub import_mode: SoundImportMode,
    /// Whether the backing file is currently reachable.
    pub link_status: SoundLinkStatus,
    /// File size in bytes.
    pub size_bytes: u64,
    /// Decoded duration in milliseconds, if available.
    pub duration_ms: Option<u64>,
    /// Registration timestamp.
    pub registered_at: DateTime<Utc>,
    /// Optional category name.
    pub category: Option<String>,
    /// Optional description.
    pub description: Option<String>,
    /// Favorite toggle.
    pub is_favorite: bool,
    /// Optional keyboard shortcut string.
    pub shortcut: Option<String>,
}

/// Validates that an audio path uses a supported format (`.mp3` in v0.1.0, spec.md 11.7).
pub fn validate_audio_format(path: &Path) -> AtlasResult<AudioFormat> {
    if path.to_string_lossy().contains('\0') {
        return Err(AtlasError::PathViolation(
            "audio path contains NUL byte".to_owned(),
        ));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("mp3") => Ok(AudioFormat::Mp3),
        Some(other) => Err(AtlasError::UnsupportedFormat(format!(
            "unsupported audio format '.{other}'; Atlas v0.1.0 supports .mp3"
        ))),
        None => Err(AtlasError::UnsupportedFormat(
            "audio file has no extension; expected .mp3".to_owned(),
        )),
    }
}

/// Sound library management contract (spec.md 11.2 & 11.7).
#[async_trait]
pub trait AudioLibrary: Send + Sync {
    /// Lists all registered sounds, optionally filtered by category.
    async fn list_sounds(&self, category: Option<&str>) -> AtlasResult<Vec<SoundItem>>;

    /// Renames a registered sound without modifying the original MP3 file.
    async fn rename_sound(&self, id: SoundId, new_name: &str) -> AtlasResult<()>;

    /// Removes a sound from the library; requires explicit [`ConsentToken`] (spec.md 11.7).
    async fn delete_sound(&self, id: SoundId, consent: &ConsentToken) -> AtlasResult<()>;

    /// Verifies that all registered sound paths exist on disk, returning missing IDs.
    async fn check_broken_links(&self) -> AtlasResult<Vec<SoundId>>;
}

/// Custom MP3 import contract (spec.md 11.3 & 17.3).
#[async_trait]
pub trait AudioImporter: Send + Sync {
    /// Validates and registers a local MP3 file using the requested [`SoundImportMode`].
    async fn import_mp3(
        &self,
        source_path: &Path,
        name: String,
        category: Option<String>,
        mode: SoundImportMode,
    ) -> AtlasResult<SoundItem>;
}

/// Cross-platform audio playback engine contract (Windows, Linux, Android — spec.md 11.4, 11.5, 11.8).
#[async_trait]
pub trait AudioPlayer: Send + Sync {
    /// Starts playback of `sound_id` with validated [`PlaybackOptions`].
    async fn play(&self, sound_id: SoundId, options: PlaybackOptions) -> AtlasResult<()>;

    /// Pauses playback of `sound_id`.
    async fn pause(&self, sound_id: SoundId) -> AtlasResult<()>;

    /// Stops playback of `sound_id`.
    async fn stop(&self, sound_id: SoundId) -> AtlasResult<()>;

    /// Stops all currently playing sounds (spec.md 11.6).
    async fn stop_all(&self) -> AtlasResult<()>;

    /// Seeks to `position_ms` on an active sound.
    async fn seek(&self, sound_id: SoundId, position_ms: u64) -> AtlasResult<()>;

    /// Updates per-sound volume (`0.0..=1.0`).
    async fn set_volume(&self, sound_id: SoundId, volume: f32) -> AtlasResult<()>;

    /// Switches between concurrent and exclusive playback modes.
    async fn set_playback_mode(&self, mode: PlaybackMode) -> AtlasResult<()>;

    /// Returns currently playing sound IDs.
    async fn active_sounds(&self) -> AtlasResult<Vec<SoundId>>;
}

/// Atlas Soundboard module implementation registered with [`atlas_core::ModuleRegistry`].
#[derive(Debug, Default)]
pub struct SoundboardModule {
    library_dir: Option<PathBuf>,
    playback_mode: Option<PlaybackMode>,
    running: bool,
}

impl SoundboardModule {
    /// Creates a new uninitialized [`SoundboardModule`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            library_dir: None,
            playback_mode: None,
            running: false,
        }
    }

    /// Returns the configured playback mode once initialized.
    #[must_use]
    pub const fn playback_mode(&self) -> Option<PlaybackMode> {
        self.playback_mode
    }

    /// Returns the local sound library directory once initialized.
    #[must_use]
    pub fn library_dir(&self) -> Option<&PathBuf> {
        self.library_dir.as_ref()
    }
}

#[async_trait]
impl Module for SoundboardModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: ModuleId::Soundboard,
            name: "Atlas Soundboard",
            version: env!("CARGO_PKG_VERSION"),
            description: "Local audio library, custom MP3 import, and cross-platform playback",
        }
    }

    async fn init(&mut self, ctx: ModuleContext) -> AtlasResult<()> {
        let cfg = ctx.config();
        self.library_dir = Some(cfg.sound_library_dir.clone());
        self.playback_mode = Some(PlaybackMode::Concurrent {
            max_voices: cfg.resource_limits.max_concurrent_sounds,
        });
        self.running = true;
        tracing::info!(
            max_voices = cfg.resource_limits.max_concurrent_sounds,
            "atlas-soundboard module initialized"
        );
        Ok(())
    }

    async fn shutdown(&mut self) -> AtlasResult<()> {
        self.running = false;
        Ok(())
    }

    fn health_check(&self) -> ModuleHealth {
        if self.running {
            ModuleHealth::Running
        } else {
            ModuleHealth::Stopped
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atlas_core::{AppConfig, AppState};

    use super::*;

    #[test]
    fn audio_format_and_volume_validation_reject_invalid_inputs() {
        assert_eq!(
            validate_audio_format(Path::new("effects/chime.MP3")).expect("mp3"),
            AudioFormat::Mp3
        );
        assert!(matches!(
            validate_audio_format(Path::new("effects/song.wav")),
            Err(AtlasError::UnsupportedFormat(_))
        ));
        assert!(matches!(
            validate_audio_format(Path::new("effects/noext")),
            Err(AtlasError::UnsupportedFormat(_))
        ));

        assert!(PlaybackOptions::default().validate().is_ok());
        assert!(PlaybackOptions {
            volume: -0.1,
            ..PlaybackOptions::default()
        }
        .validate()
        .is_err());
        assert!(PlaybackOptions {
            volume: 1.5,
            ..PlaybackOptions::default()
        }
        .validate()
        .is_err());
        assert!(PlaybackOptions {
            volume: f32::NAN,
            ..PlaybackOptions::default()
        }
        .validate()
        .is_err());
    }

    #[tokio::test]
    async fn soundboard_module_lifecycle() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(AppConfig::for_data_dir(dir.path())).expect("state");
        state
            .register_module(Box::new(SoundboardModule::new()))
            .await
            .expect("register");
        let results = state.start().await.expect("start");
        assert!(results[0].1.is_ok());
        assert_eq!(
            state.module_status(&ModuleId::Soundboard).await,
            Some(ModuleHealth::Running)
        );
        state.shutdown(Duration::from_secs(1)).await.expect("stop");
        assert_eq!(
            state.module_status(&ModuleId::Soundboard).await,
            Some(ModuleHealth::Stopped)
        );
    }
}
