//! SQLite-backed audio library, built-in sound seeding, custom MP3 import
//! (`ReferenceOriginal` / `CopyToLibrary`), broken-link detection, and consent-gated
//! deletion (spec.md 6.4, 11.2, 11.3, 11.7, 17.3).

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use atlas_core::{
    normalize_lexical, validate_within_root, AtlasError, AtlasResult, ConsentToken, SoundId,
};
use atlas_storage::{SoundRecord, SoundStore, SqliteStorage};

use crate::mp3_probe::{minimal_silent_mp3_bytes, probe_mp3_sync};
use crate::{
    validate_audio_format, AudioFormat, AudioImporter, AudioLibrary, SoundImportMode, SoundItem,
    SoundLinkStatus,
};

/// Required [`ConsentToken`] action string for [`AudioLibrary::delete_sound`].
pub const DELETE_SOUND_CONSENT_ACTION: &str = "delete_sound";

/// Default maximum MP3 file size accepted during import (50 MiB, spec.md 17.3).
pub const DEFAULT_MAX_SOUND_BYTES: u64 = 50 * 1024 * 1024;

/// Optional field updates applied via [`SqliteSoundLibrary::update_metadata`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoundMetadataUpdate {
    /// Optional new display name.
    pub name: Option<String>,
    /// Optional category update (`Some(None)` clears category).
    pub category: Option<Option<String>>,
    /// Optional description update (`Some(None)` clears description).
    pub description: Option<Option<String>>,
    /// Optional favorite flag update.
    pub is_favorite: Option<bool>,
    /// Optional shortcut update (`Some(None)` clears shortcut).
    pub shortcut: Option<Option<String>>,
}

/// Local soundboard library backed by [`SqliteStorage`] and an internal audio directory.
#[derive(Debug, Clone)]
pub struct SqliteSoundLibrary {
    storage: SqliteStorage,
    library_dir: PathBuf,
    max_file_size_bytes: u64,
}

impl SqliteSoundLibrary {
    /// Creates a new sound library storing copied/default audio files under `library_dir`.
    pub fn new(storage: SqliteStorage, library_dir: impl Into<PathBuf>) -> AtlasResult<Self> {
        let library_dir = library_dir.into();
        if library_dir.as_os_str().is_empty() {
            return Err(AtlasError::Config(
                "sound library directory must not be empty".to_owned(),
            ));
        }
        let normalized = normalize_lexical(&library_dir)?;
        Ok(Self {
            storage,
            library_dir: normalized,
            max_file_size_bytes: DEFAULT_MAX_SOUND_BYTES,
        })
    }

    /// Overrides the maximum allowed audio file size in bytes (must be >= 1).
    pub fn with_max_file_size(mut self, max_bytes: u64) -> AtlasResult<Self> {
        if max_bytes == 0 {
            return Err(AtlasError::Config(
                "max_file_size_bytes must be >= 1".to_owned(),
            ));
        }
        self.max_file_size_bytes = max_bytes;
        Ok(self)
    }

    /// Returns a reference to the underlying [`SqliteStorage`].
    #[must_use]
    pub fn storage(&self) -> &SqliteStorage {
        &self.storage
    }

    /// Returns the managed internal sound library directory.
    #[must_use]
    pub fn library_dir(&self) -> &Path {
        &self.library_dir
    }

    /// Idempotently seeds built-in default sounds into `library_dir` and SQLite (spec.md 11.2).
    pub async fn seed_default_sounds(&self) -> AtlasResult<Vec<SoundItem>> {
        let defaults = [
            (
                "atlas_default_chime.mp3",
                "Notification Chime",
                "Built-in notification chime",
            ),
            (
                "atlas_default_bell.mp3",
                "Focus Bell",
                "Built-in soft focus bell",
            ),
        ];

        let existing = self.storage.list_sounds(None, false).await?;
        let mut seeded = Vec::new();

        tokio::fs::create_dir_all(&self.library_dir)
            .await
            .map_err(|e| AtlasError::io("creating sound library directory", e))?;

        for (file_name, display_name, description) in defaults {
            let target_path = self.library_dir.join(file_name);
            if let Some(found) = existing
                .iter()
                .find(|s| s.name == display_name && s.is_copied_to_library)
            {
                if !tokio::fs::try_exists(&found.file_path)
                    .await
                    .unwrap_or(false)
                {
                    write_bytes_atomically(&found.file_path, minimal_silent_mp3_bytes()).await?;
                }
                seeded.push(record_to_sound_item(found.clone()).await);
                continue;
            }

            if !tokio::fs::try_exists(&target_path).await.unwrap_or(false) {
                write_bytes_atomically(&target_path, minimal_silent_mp3_bytes()).await?;
            }

            let probe_target = target_path.clone();
            let probe = tokio::task::spawn_blocking(move || probe_mp3_sync(&probe_target))
                .await
                .map_err(|e| AtlasError::Internal(format!("default sound probe failed: {e}")))??;

            let record = SoundRecord {
                id: SoundId::new(),
                name: display_name.to_owned(),
                file_path: target_path,
                is_copied_to_library: true,
                size_bytes: probe.size_bytes,
                duration_ms: Some(probe.duration_ms),
                category: Some("Built-in".to_owned()),
                description: Some(description.to_owned()),
                is_favorite: false,
                shortcut: None,
                registered_at: Utc::now(),
            };
            self.storage.upsert_sound(&record).await?;
            seeded.push(record_to_sound_item(record).await);
        }

        Ok(seeded)
    }

    /// Retrieves a single sound by ID with live [`SoundLinkStatus`].
    pub async fn get_sound(&self, id: SoundId) -> AtlasResult<Option<SoundItem>> {
        let Some(rec) = self.storage.get_sound(id).await? else {
            return Ok(None);
        };
        Ok(Some(record_to_sound_item(rec).await))
    }

    /// Searches registered sounds by name, category, or description (spec.md 11.6).
    pub async fn search_sounds(
        &self,
        query: &str,
        category: Option<&str>,
        favorites_only: bool,
    ) -> AtlasResult<Vec<SoundItem>> {
        let records = self.storage.list_sounds(category, favorites_only).await?;
        let needle = query.trim().to_lowercase();
        let mut results = Vec::new();

        for rec in records {
            if !needle.is_empty() {
                let in_name = rec.name.to_lowercase().contains(&needle);
                let in_cat = rec
                    .category
                    .as_deref()
                    .is_some_and(|c| c.to_lowercase().contains(&needle));
                let in_desc = rec
                    .description
                    .as_deref()
                    .is_some_and(|d| d.to_lowercase().contains(&needle));
                if !(in_name || in_cat || in_desc) {
                    continue;
                }
            }
            results.push(record_to_sound_item(rec).await);
        }
        Ok(results)
    }

    /// Looks up a registered sound by its assigned keyboard shortcut (spec.md 11.6).
    pub async fn find_by_shortcut(&self, shortcut: &str) -> AtlasResult<Option<SoundItem>> {
        let trimmed = shortcut.trim();
        if trimmed.is_empty() {
            return Err(AtlasError::Validation(
                "shortcut must not be empty".to_owned(),
            ));
        }
        let Some(rec) = self.storage.find_sound_by_shortcut(trimmed).await? else {
            return Ok(None);
        };
        Ok(Some(record_to_sound_item(rec).await))
    }

    /// Updates mutable metadata (name, category, description, favorite, unique shortcut)
    /// without ever modifying the backing MP3 file (spec.md 11.7).
    pub async fn update_metadata(
        &self,
        id: SoundId,
        update: SoundMetadataUpdate,
    ) -> AtlasResult<SoundItem> {
        let mut rec = self
            .storage
            .get_sound(id)
            .await?
            .ok_or_else(|| AtlasError::NotFound {
                entity: "Sound".to_owned(),
                id: id.to_string(),
            })?;

        if let Some(new_name) = update.name {
            let trimmed = new_name.trim();
            if trimmed.is_empty() {
                return Err(AtlasError::Validation(
                    "sound name must not be empty".to_owned(),
                ));
            }
            rec.name = trimmed.to_owned();
        }
        if let Some(cat) = update.category {
            rec.category = cat.and_then(|c| {
                let t = c.trim();
                (!t.is_empty()).then(|| t.to_owned())
            });
        }
        if let Some(desc) = update.description {
            rec.description = desc.and_then(|d| {
                let t = d.trim();
                (!t.is_empty()).then(|| t.to_owned())
            });
        }
        if let Some(fav) = update.is_favorite {
            rec.is_favorite = fav;
        }
        if let Some(shortcut_opt) = update.shortcut {
            let normalized = shortcut_opt.and_then(|s| {
                let t = s.trim();
                (!t.is_empty()).then(|| t.to_owned())
            });
            if let Some(ref sc) = normalized {
                if let Some(conflict) = self.storage.find_sound_by_shortcut(sc).await? {
                    if conflict.id != id {
                        return Err(AtlasError::AlreadyExists {
                            entity: "SoundShortcut".to_owned(),
                            id: sc.clone(),
                        });
                    }
                }
            }
            rec.shortcut = normalized;
        }

        self.storage.upsert_sound(&rec).await?;
        Ok(record_to_sound_item(rec).await)
    }
}

#[async_trait]
impl AudioImporter for SqliteSoundLibrary {
    async fn import_mp3(
        &self,
        source_path: &Path,
        name: String,
        category: Option<String>,
        mode: SoundImportMode,
    ) -> AtlasResult<SoundItem> {
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err(AtlasError::Validation(
                "sound name must not be empty".to_owned(),
            ));
        }
        if source_path.as_os_str().is_empty() {
            return Err(AtlasError::Validation(
                "audio source path must not be empty".to_owned(),
            ));
        }

        // Validate extension and NUL safety first.
        let _ = validate_audio_format(source_path)?;

        let normalized_src = normalize_lexical(source_path)?;
        let max_bytes = self.max_file_size_bytes;

        // Probe MP3 headers/frames on blocking pool (rejects corrupt/non-MP3 without touching source).
        let probe_src = normalized_src.clone();
        let probe = tokio::task::spawn_blocking(move || probe_mp3_sync(&probe_src))
            .await
            .map_err(|e| AtlasError::Internal(format!("MP3 probe task failed: {e}")))??;

        if probe.size_bytes > max_bytes {
            return Err(AtlasError::ResourceLimitExceeded(format!(
                "MP3 file size ({} bytes) exceeds maximum allowed limit ({max_bytes} bytes)",
                probe.size_bytes
            )));
        }

        let sound_id = SoundId::new();
        let (final_path, is_copied) = match mode {
            SoundImportMode::ReferenceOriginal => (normalized_src, false),
            SoundImportMode::CopyToLibrary => {
                tokio::fs::create_dir_all(&self.library_dir)
                    .await
                    .map_err(|e| AtlasError::io("creating sound library directory", e))?;
                let dest = self.library_dir.join(format!("{sound_id}.mp3"));
                let src_for_copy = normalized_src.clone();
                let dst_for_copy = dest.clone();
                tokio::task::spawn_blocking(move || {
                    copy_file_atomically(&src_for_copy, &dst_for_copy)
                })
                .await
                .map_err(|e| AtlasError::Internal(format!("sound copy task failed: {e}")))??;
                (dest, true)
            }
        };

        let clean_category = category.and_then(|c| {
            let t = c.trim();
            (!t.is_empty()).then(|| t.to_owned())
        });

        let record = SoundRecord {
            id: sound_id,
            name: trimmed_name.to_owned(),
            file_path: final_path.clone(),
            is_copied_to_library: is_copied,
            size_bytes: probe.size_bytes,
            duration_ms: Some(probe.duration_ms),
            category: clean_category,
            description: None,
            is_favorite: false,
            shortcut: None,
            registered_at: Utc::now(),
        };

        if let Err(err) = self.storage.upsert_sound(&record).await {
            // Roll back copied file if DB persistence failed.
            if is_copied {
                let _ = tokio::fs::remove_file(&final_path).await;
            }
            return Err(err);
        }

        tracing::info!(
            sound_id = %sound_id,
            size_bytes = probe.size_bytes,
            duration_ms = probe.duration_ms,
            copied = is_copied,
            "imported MP3 into soundboard library"
        );
        Ok(record_to_sound_item(record).await)
    }
}

#[async_trait]
impl AudioLibrary for SqliteSoundLibrary {
    async fn list_sounds(&self, category: Option<&str>) -> AtlasResult<Vec<SoundItem>> {
        let records = self.storage.list_sounds(category, false).await?;
        let mut items = Vec::with_capacity(records.len());
        for rec in records {
            items.push(record_to_sound_item(rec).await);
        }
        Ok(items)
    }

    async fn rename_sound(&self, id: SoundId, new_name: &str) -> AtlasResult<()> {
        self.update_metadata(
            id,
            SoundMetadataUpdate {
                name: Some(new_name.to_owned()),
                ..SoundMetadataUpdate::default()
            },
        )
        .await?;
        Ok(())
    }

    async fn delete_sound(&self, id: SoundId, consent: &ConsentToken) -> AtlasResult<()> {
        consent.require_confirmed(DELETE_SOUND_CONSENT_ACTION)?;
        let existing = self
            .storage
            .get_sound(id)
            .await?
            .ok_or_else(|| AtlasError::NotFound {
                entity: "Sound".to_owned(),
                id: id.to_string(),
            })?;

        self.storage.delete_sound(id).await?;

        // ONLY delete the backing file when it is an internal Atlas library copy strictly inside `library_dir`.
        // Original user files referenced via `ReferenceOriginal` are NEVER deleted (spec.md 6.4 & 11.7).
        if existing.is_copied_to_library {
            let lib_dir = self.library_dir.clone();
            let candidate = existing.file_path.clone();
            let safe_inside =
                tokio::task::spawn_blocking(move || validate_within_root(&lib_dir, &candidate))
                    .await
                    .map_err(|e| {
                        AtlasError::Internal(format!("sound path boundary check failed: {e}"))
                    })?;
            if let Ok(resolved_copy) = safe_inside {
                if tokio::fs::try_exists(&resolved_copy).await.unwrap_or(false) {
                    let _ = tokio::fs::remove_file(&resolved_copy).await;
                }
            }
        }

        tracing::info!(
            sound_id = %id,
            was_library_copy = existing.is_copied_to_library,
            "deleted sound from soundboard library"
        );
        Ok(())
    }

    async fn check_broken_links(&self) -> AtlasResult<Vec<SoundId>> {
        let records = self.storage.list_sounds(None, false).await?;
        let mut broken = Vec::new();
        for rec in records {
            if matches!(tokio::fs::try_exists(&rec.file_path).await, Ok(false)) {
                broken.push(rec.id);
            }
        }
        Ok(broken)
    }
}

async fn record_to_sound_item(rec: SoundRecord) -> SoundItem {
    let link_status = match tokio::fs::try_exists(&rec.file_path).await {
        Ok(true) => SoundLinkStatus::Available,
        _ => SoundLinkStatus::MissingSource,
    };
    SoundItem {
        id: rec.id,
        name: rec.name,
        file_path: rec.file_path,
        format: AudioFormat::Mp3,
        import_mode: if rec.is_copied_to_library {
            SoundImportMode::CopyToLibrary
        } else {
            SoundImportMode::ReferenceOriginal
        },
        link_status,
        size_bytes: rec.size_bytes,
        duration_ms: rec.duration_ms,
        registered_at: rec.registered_at,
        category: rec.category,
        description: rec.description,
        is_favorite: rec.is_favorite,
        shortcut: rec.shortcut,
    }
}

async fn write_bytes_atomically(dest: &Path, bytes: &[u8]) -> AtlasResult<()> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(".atlas-sound-{}.tmp", Uuid::new_v4()));
    tokio::fs::write(&tmp, bytes)
        .await
        .map_err(|e| AtlasError::io("writing temporary sound asset", e))?;
    if let Err(err) = tokio::fs::rename(&tmp, dest).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(AtlasError::io("finalizing sound asset file", err));
    }
    Ok(())
}

fn copy_file_atomically(src: &Path, dest: &Path) -> AtlasResult<()> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(".atlas-sound-copy-{}.tmp", Uuid::new_v4()));
    if let Err(err) = std::fs::copy(src, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(AtlasError::io("copying MP3 into Atlas library", err));
    }
    if let Err(err) = std::fs::rename(&tmp, dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(AtlasError::io(
            "finalizing copied MP3 in Atlas library",
            err,
        ));
    }
    Ok(())
}
