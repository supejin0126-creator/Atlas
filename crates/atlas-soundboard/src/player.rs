//! Cross-platform soundboard playback controller with pluggable [`AudioOutputBackend`],
//! bounded concurrent voices, exclusive mode, shortcut triggers, and error isolation
//! (spec.md 11.4, 11.5, 11.6, 11.8, 18.4).

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use atlas_core::{
    AtlasError, AtlasEvent, AtlasResult, EventBus, ModuleId, PlaybackEventState, SoundId,
};

use crate::library::SqliteSoundLibrary;
use crate::mp3_probe::probe_mp3_sync;
use crate::{AudioPlayer, PlaybackMode, PlaybackOptions, PlaybackState, SoundLinkStatus};

/// Immutable snapshot of an active or paused playback voice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveVoiceSnapshot {
    /// Playing/paused sound identifier.
    pub sound_id: SoundId,
    /// Current playback state.
    pub state: PlaybackState,
    /// Active playback options (volume, loop, position).
    pub options: PlaybackOptions,
    /// Decoded total duration in milliseconds, if known.
    pub duration_ms: Option<u64>,
}

/// Pluggable audio output backend allowing OS/WebView audio engines on Windows, Linux,
/// and Android while remaining testable on headless CI runners (spec.md 11.8 & 18.4).
#[async_trait]
pub trait AudioOutputBackend: Send + Sync {
    /// Starts audio output for `sound_id` from local `path`.
    async fn start_playback(
        &self,
        sound_id: SoundId,
        path: &Path,
        options: PlaybackOptions,
    ) -> AtlasResult<()>;

    /// Pauses an active voice.
    async fn pause_playback(&self, sound_id: SoundId) -> AtlasResult<()>;

    /// Resumes a paused voice.
    async fn resume_playback(&self, sound_id: SoundId) -> AtlasResult<()>;

    /// Stops and releases an active or paused voice.
    async fn stop_playback(&self, sound_id: SoundId) -> AtlasResult<()>;

    /// Stops and releases all voices.
    async fn stop_all_playback(&self) -> AtlasResult<()>;

    /// Seeks an active or paused voice to `position_ms`.
    async fn seek_playback(&self, sound_id: SoundId, position_ms: u64) -> AtlasResult<()>;

    /// Updates linear gain (`0.0..=1.0`) for an active or paused voice.
    async fn set_voice_volume(&self, sound_id: SoundId, volume: f32) -> AtlasResult<()>;
}

/// Deterministic, zero-hardware audio output backend for headless CI, tests, and
/// platforms delegating PCM output to the UI/WebView layer.
#[derive(Debug, Default)]
pub struct HeadlessAudioBackend {
    voices: Mutex<HashMap<SoundId, (PlaybackState, PlaybackOptions)>>,
}

impl HeadlessAudioBackend {
    /// Creates a new headless audio backend.
    #[must_use]
    pub fn new() -> Self {
        Self {
            voices: Mutex::new(HashMap::new()),
        }
    }
}

#[async_trait]
impl AudioOutputBackend for HeadlessAudioBackend {
    async fn start_playback(
        &self,
        sound_id: SoundId,
        _path: &Path,
        options: PlaybackOptions,
    ) -> AtlasResult<()> {
        let mut guard = self.voices.lock().await;
        guard.insert(sound_id, (PlaybackState::Playing, options));
        Ok(())
    }

    async fn pause_playback(&self, sound_id: SoundId) -> AtlasResult<()> {
        let mut guard = self.voices.lock().await;
        let entry = guard
            .get_mut(&sound_id)
            .ok_or_else(|| AtlasError::NotFound {
                entity: "ActiveVoice".to_owned(),
                id: sound_id.to_string(),
            })?;
        entry.0 = PlaybackState::Paused;
        Ok(())
    }

    async fn resume_playback(&self, sound_id: SoundId) -> AtlasResult<()> {
        let mut guard = self.voices.lock().await;
        let entry = guard
            .get_mut(&sound_id)
            .ok_or_else(|| AtlasError::NotFound {
                entity: "ActiveVoice".to_owned(),
                id: sound_id.to_string(),
            })?;
        entry.0 = PlaybackState::Playing;
        Ok(())
    }

    async fn stop_playback(&self, sound_id: SoundId) -> AtlasResult<()> {
        let mut guard = self.voices.lock().await;
        guard.remove(&sound_id);
        Ok(())
    }

    async fn stop_all_playback(&self) -> AtlasResult<()> {
        let mut guard = self.voices.lock().await;
        guard.clear();
        Ok(())
    }

    async fn seek_playback(&self, sound_id: SoundId, position_ms: u64) -> AtlasResult<()> {
        let mut guard = self.voices.lock().await;
        let entry = guard
            .get_mut(&sound_id)
            .ok_or_else(|| AtlasError::NotFound {
                entity: "ActiveVoice".to_owned(),
                id: sound_id.to_string(),
            })?;
        entry.1.position_ms = position_ms;
        Ok(())
    }

    async fn set_voice_volume(&self, sound_id: SoundId, volume: f32) -> AtlasResult<()> {
        let mut guard = self.voices.lock().await;
        let entry = guard
            .get_mut(&sound_id)
            .ok_or_else(|| AtlasError::NotFound {
                entity: "ActiveVoice".to_owned(),
                id: sound_id.to_string(),
            })?;
        entry.1.volume = volume;
        Ok(())
    }
}

#[derive(Debug)]
struct PlayerInner {
    mode: PlaybackMode,
    voices: HashMap<SoundId, ActiveVoiceSnapshot>,
}

/// Thread-safe soundboard playback controller implementing [`AudioPlayer`].
#[derive(Clone)]
pub struct SoundboardPlayer {
    library: SqliteSoundLibrary,
    backend: Arc<dyn AudioOutputBackend>,
    events: Option<EventBus>,
    state: Arc<Mutex<PlayerInner>>,
}

impl fmt::Debug for SoundboardPlayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SoundboardPlayer")
            .field("has_events", &self.events.is_some())
            .finish()
    }
}

impl SoundboardPlayer {
    /// Creates a new soundboard player with a custom [`AudioOutputBackend`].
    pub fn new(
        library: SqliteSoundLibrary,
        backend: Arc<dyn AudioOutputBackend>,
        mode: PlaybackMode,
    ) -> AtlasResult<Self> {
        validate_playback_mode(mode)?;
        Ok(Self {
            library,
            backend,
            events: None,
            state: Arc::new(Mutex::new(PlayerInner {
                mode,
                voices: HashMap::new(),
            })),
        })
    }

    /// Creates a soundboard player backed by [`HeadlessAudioBackend`].
    pub fn headless(library: SqliteSoundLibrary, mode: PlaybackMode) -> AtlasResult<Self> {
        Self::new(library, Arc::new(HeadlessAudioBackend::new()), mode)
    }

    /// Attaches an [`EventBus`] to emit [`AtlasEvent::SoundPlaybackChanged`] notifications.
    #[must_use]
    pub fn with_events(mut self, events: EventBus) -> Self {
        self.events = Some(events);
        self
    }

    /// Returns the currently configured [`PlaybackMode`].
    pub async fn playback_mode(&self) -> PlaybackMode {
        self.state.lock().await.mode
    }

    /// Returns the current voice snapshot for `sound_id`, if active or paused.
    pub async fn voice_state(&self, sound_id: SoundId) -> Option<ActiveVoiceSnapshot> {
        self.state.lock().await.voices.get(&sound_id).cloned()
    }

    /// Returns snapshots for all currently active or paused voices.
    pub async fn all_voices(&self) -> Vec<ActiveVoiceSnapshot> {
        let mut voices: Vec<_> = self.state.lock().await.voices.values().cloned().collect();
        voices.sort_by_key(|v| v.sound_id);
        voices
    }

    /// Resumes a paused sound voice.
    pub async fn resume(&self, sound_id: SoundId) -> AtlasResult<()> {
        let mut guard = self.state.lock().await;
        let voice = guard
            .voices
            .get_mut(&sound_id)
            .ok_or_else(|| AtlasError::NotFound {
                entity: "ActiveVoice".to_owned(),
                id: sound_id.to_string(),
            })?;
        if voice.state != PlaybackState::Paused {
            return Ok(());
        }
        self.backend.resume_playback(sound_id).await?;
        voice.state = PlaybackState::Playing;
        self.emit_playback_event(sound_id, PlaybackEventState::Playing);
        Ok(())
    }

    /// Triggers playback for the sound bound to `shortcut` (spec.md 11.6).
    pub async fn play_by_shortcut(
        &self,
        shortcut: &str,
        options: PlaybackOptions,
    ) -> AtlasResult<SoundId> {
        let item = self
            .library
            .find_by_shortcut(shortcut)
            .await?
            .ok_or_else(|| AtlasError::NotFound {
                entity: "SoundShortcut".to_owned(),
                id: shortcut.to_owned(),
            })?;
        self.play(item.id, options).await?;
        Ok(item.id)
    }

    fn emit_playback_event(&self, sound_id: SoundId, state: PlaybackEventState) {
        if let Some(bus) = &self.events {
            bus.publish(
                ModuleId::Soundboard,
                AtlasEvent::SoundPlaybackChanged { sound_id, state },
            );
        }
    }
}

#[async_trait]
impl AudioPlayer for SoundboardPlayer {
    async fn play(&self, sound_id: SoundId, options: PlaybackOptions) -> AtlasResult<()> {
        options.validate()?;

        let sound =
            self.library
                .get_sound(sound_id)
                .await?
                .ok_or_else(|| AtlasError::NotFound {
                    entity: "Sound".to_owned(),
                    id: sound_id.to_string(),
                })?;

        if sound.link_status != SoundLinkStatus::Available {
            self.emit_playback_event(sound_id, PlaybackEventState::Error);
            return Err(AtlasError::NotFound {
                entity: "AudioFile".to_owned(),
                id: sound_id.to_string(),
            });
        }

        // Re-verify MP3 readability/validity before handing to audio backend (spec.md 17.3).
        let verify_path = sound.file_path.clone();
        let probe_res = tokio::task::spawn_blocking(move || probe_mp3_sync(&verify_path))
            .await
            .map_err(|e| AtlasError::Internal(format!("pre-playback probe task failed: {e}")))?;
        let probe = match probe_res {
            Ok(info) => info,
            Err(err) => {
                self.emit_playback_event(sound_id, PlaybackEventState::Error);
                return Err(err);
            }
        };

        let mut normalized_opts = options;
        if probe.duration_ms > 0 && normalized_opts.position_ms > probe.duration_ms {
            normalized_opts.position_ms = probe.duration_ms;
        }

        let mut guard = self.state.lock().await;
        match guard.mode {
            PlaybackMode::Exclusive => {
                if !guard.voices.is_empty() {
                    let prev_ids: Vec<SoundId> = guard.voices.keys().copied().collect();
                    if let Err(err) = self.backend.stop_all_playback().await {
                        tracing::warn!(error = %err, "backend stop_all failed during exclusive switch");
                    }
                    guard.voices.clear();
                    for prev in prev_ids {
                        self.emit_playback_event(prev, PlaybackEventState::Stopped);
                    }
                }
            }
            PlaybackMode::Concurrent { max_voices } => {
                if !guard.voices.contains_key(&sound_id) && guard.voices.len() >= max_voices {
                    return Err(AtlasError::ResourceLimitExceeded(format!(
                        "maximum concurrent soundboard voices ({max_voices}) reached"
                    )));
                }
            }
        }

        if let Err(err) = self
            .backend
            .start_playback(sound_id, &sound.file_path, normalized_opts)
            .await
        {
            self.emit_playback_event(sound_id, PlaybackEventState::Error);
            tracing::warn!(sound_id = %sound_id, error = %err, "audio backend failed to start playback");
            return Err(err);
        }

        guard.voices.insert(
            sound_id,
            ActiveVoiceSnapshot {
                sound_id,
                state: PlaybackState::Playing,
                options: normalized_opts,
                duration_ms: Some(probe.duration_ms),
            },
        );
        self.emit_playback_event(sound_id, PlaybackEventState::Playing);
        Ok(())
    }

    async fn pause(&self, sound_id: SoundId) -> AtlasResult<()> {
        let mut guard = self.state.lock().await;
        let voice = guard
            .voices
            .get_mut(&sound_id)
            .ok_or_else(|| AtlasError::NotFound {
                entity: "ActiveVoice".to_owned(),
                id: sound_id.to_string(),
            })?;
        self.backend.pause_playback(sound_id).await?;
        voice.state = PlaybackState::Paused;
        self.emit_playback_event(sound_id, PlaybackEventState::Paused);
        Ok(())
    }

    async fn stop(&self, sound_id: SoundId) -> AtlasResult<()> {
        let mut guard = self.state.lock().await;
        let removed = guard.voices.remove(&sound_id);
        let _ = self.backend.stop_playback(sound_id).await;
        if removed.is_some() {
            self.emit_playback_event(sound_id, PlaybackEventState::Stopped);
        }
        Ok(())
    }

    async fn stop_all(&self) -> AtlasResult<()> {
        let mut guard = self.state.lock().await;
        let ids: Vec<SoundId> = guard.voices.keys().copied().collect();
        self.backend.stop_all_playback().await?;
        guard.voices.clear();
        for id in ids {
            self.emit_playback_event(id, PlaybackEventState::Stopped);
        }
        Ok(())
    }

    async fn seek(&self, sound_id: SoundId, position_ms: u64) -> AtlasResult<()> {
        let mut guard = self.state.lock().await;
        let voice = guard
            .voices
            .get_mut(&sound_id)
            .ok_or_else(|| AtlasError::NotFound {
                entity: "ActiveVoice".to_owned(),
                id: sound_id.to_string(),
            })?;
        let clamped = match voice.duration_ms {
            Some(dur) if dur > 0 => position_ms.min(dur),
            _ => position_ms,
        };
        self.backend.seek_playback(sound_id, clamped).await?;
        voice.options.position_ms = clamped;
        Ok(())
    }

    async fn set_volume(&self, sound_id: SoundId, volume: f32) -> AtlasResult<()> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            return Err(AtlasError::Validation(
                "sound volume must be a finite value between 0.0 and 1.0".to_owned(),
            ));
        }
        let mut guard = self.state.lock().await;
        let voice = guard
            .voices
            .get_mut(&sound_id)
            .ok_or_else(|| AtlasError::NotFound {
                entity: "ActiveVoice".to_owned(),
                id: sound_id.to_string(),
            })?;
        self.backend.set_voice_volume(sound_id, volume).await?;
        voice.options.volume = volume;
        Ok(())
    }

    async fn set_playback_mode(&self, mode: PlaybackMode) -> AtlasResult<()> {
        validate_playback_mode(mode)?;
        let mut guard = self.state.lock().await;
        guard.mode = mode;

        // If switching to Exclusive or reducing max_voices while excess voices are active,
        // stop excess voices cleanly so the new invariant holds immediately.
        let max_allowed = match mode {
            PlaybackMode::Exclusive => 1,
            PlaybackMode::Concurrent { max_voices } => max_voices,
        };
        if guard.voices.len() > max_allowed {
            let mut ids: Vec<SoundId> = guard.voices.keys().copied().collect();
            ids.sort();
            for excess in ids.into_iter().skip(max_allowed) {
                let _ = self.backend.stop_playback(excess).await;
                guard.voices.remove(&excess);
                self.emit_playback_event(excess, PlaybackEventState::Stopped);
            }
        }
        Ok(())
    }

    async fn active_sounds(&self) -> AtlasResult<Vec<SoundId>> {
        let guard = self.state.lock().await;
        let mut ids: Vec<SoundId> = guard
            .voices
            .values()
            .filter(|v| v.state == PlaybackState::Playing)
            .map(|v| v.sound_id)
            .collect();
        ids.sort();
        Ok(ids)
    }
}

fn validate_playback_mode(mode: PlaybackMode) -> AtlasResult<()> {
    if let PlaybackMode::Concurrent { max_voices } = mode {
        if max_voices == 0 {
            return Err(AtlasError::Validation(
                "PlaybackMode::Concurrent max_voices must be >= 1".to_owned(),
            ));
        }
    }
    Ok(())
}
