//! Soundboard library manifest backup and restore (spec.md Sections 6.3 & 11.7).
//!
//! Exports registered soundboard items as a versioned local JSON manifest using
//! atomic temporary-file writes and restores them into [`SoundStore`] while
//! detecting broken/missing source links cleanly.

use std::collections::HashSet;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use atlas_core::{AtlasError, AtlasResult, SoundId};
use atlas_storage::{SoundRecord, SoundStore};

use crate::{validate_audio_format, SoundImportMode, SoundItem};

/// Current manifest format version for soundboard backups.
pub const SOUNDBOARD_MANIFEST_VERSION: u32 = 1;

/// Versioned local JSON manifest representing a soundboard library snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoundboardManifest {
    /// Manifest schema version (currently [`SOUNDBOARD_MANIFEST_VERSION`]).
    pub version: u32,
    /// UTC timestamp when the manifest was exported.
    pub exported_at: DateTime<Utc>,
    /// Exported sound items.
    pub sounds: Vec<SoundItem>,
}

/// Summary returned after restoring a [`SoundboardManifest`] into storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoundboardRestoreReport {
    /// Total sound entries present in the manifest.
    pub total_entries: usize,
    /// Number of entries written into storage.
    pub imported: usize,
    /// Number of existing entries skipped when `overwrite_existing` is `false`.
    pub skipped_existing: usize,
    /// Sound IDs whose backing MP3 file does not currently exist on disk.
    pub broken_links: Vec<SoundId>,
}

/// Exports `sounds` to a local JSON manifest file at `destination`.
///
/// Refuses to overwrite an existing file unless `overwrite` is `true`.
pub async fn export_library_manifest(
    sounds: &[SoundItem],
    destination: &Path,
    overwrite: bool,
) -> AtlasResult<SoundboardManifest> {
    if destination.as_os_str().is_empty() {
        return Err(AtlasError::Validation(
            "manifest destination path must not be empty".to_owned(),
        ));
    }
    if destination.to_string_lossy().contains('\0') {
        return Err(AtlasError::PathViolation(
            "manifest destination path contains NUL byte".to_owned(),
        ));
    }

    let exists = tokio::fs::try_exists(destination)
        .await
        .map_err(|e| AtlasError::io("checking manifest destination existence", e))?;
    if exists && !overwrite {
        return Err(AtlasError::AlreadyExists {
            entity: "SoundboardManifest".to_owned(),
            id: destination.display().to_string(),
        });
    }

    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| AtlasError::io("creating manifest directory", e))?;
        }
    }

    let manifest = SoundboardManifest {
        version: SOUNDBOARD_MANIFEST_VERSION,
        exported_at: Utc::now(),
        sounds: sounds.to_vec(),
    };

    let serialized = serde_json::to_string_pretty(&manifest)
        .map_err(|e| AtlasError::Storage(format!("serializing soundboard manifest failed: {e}")))?;

    let token = Uuid::new_v4();
    let tmp_path = destination.with_extension(format!("json.{token}.tmp"));
    let bak_path = destination.with_extension(format!("json.{token}.bak"));

    tokio::fs::write(&tmp_path, serialized)
        .await
        .map_err(|e| AtlasError::io("writing temporary soundboard manifest", e))?;

    if let Err(first_err) = tokio::fs::rename(&tmp_path, destination).await {
        if !exists {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(AtlasError::io("committing soundboard manifest", first_err));
        }
        tokio::fs::rename(destination, &bak_path)
            .await
            .map_err(|e| AtlasError::io("backing up previous soundboard manifest", e))?;

        if let Err(swap_err) = tokio::fs::rename(&tmp_path, destination).await {
            let _ = tokio::fs::rename(&bak_path, destination).await;
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(AtlasError::io("replacing soundboard manifest", swap_err));
        }
        let _ = tokio::fs::remove_file(&bak_path).await;
    }

    tracing::info!(
        count = manifest.sounds.len(),
        "exported soundboard library manifest"
    );
    Ok(manifest)
}

/// Reads and validates a [`SoundboardManifest`] from `source`.
pub async fn load_library_manifest(source: &Path) -> AtlasResult<SoundboardManifest> {
    if source.as_os_str().is_empty() {
        return Err(AtlasError::Validation(
            "manifest source path must not be empty".to_owned(),
        ));
    }
    if source.to_string_lossy().contains('\0') {
        return Err(AtlasError::PathViolation(
            "manifest source path contains NUL byte".to_owned(),
        ));
    }

    let exists = tokio::fs::try_exists(source)
        .await
        .map_err(|e| AtlasError::io("checking manifest source existence", e))?;
    if !exists {
        return Err(AtlasError::NotFound {
            entity: "SoundboardManifest".to_owned(),
            id: source.display().to_string(),
        });
    }

    let raw = tokio::fs::read_to_string(source)
        .await
        .map_err(|e| AtlasError::io("reading soundboard manifest", e))?;
    let manifest: SoundboardManifest = serde_json::from_str(&raw)
        .map_err(|e| AtlasError::Storage(format!("corrupt soundboard manifest JSON: {e}")))?;

    if manifest.version != SOUNDBOARD_MANIFEST_VERSION {
        return Err(AtlasError::UnsupportedFormat(format!(
            "unsupported soundboard manifest version {} (expected {SOUNDBOARD_MANIFEST_VERSION})",
            manifest.version
        )));
    }

    Ok(manifest)
}

/// Restores sound entries from a JSON manifest into `store`, reporting any broken source links.
///
/// Pre-validates every entry in the manifest before writing anything to `store` so an invalid
/// entry cannot leave a partial restore behind.
pub async fn import_library_manifest<S: SoundStore>(
    store: &S,
    source: &Path,
    overwrite_existing: bool,
) -> AtlasResult<SoundboardRestoreReport> {
    let manifest = load_library_manifest(source).await?;
    let total_entries = manifest.sounds.len();

    // Pre-validate all manifest entries atomically before any DB mutation.
    let mut seen_ids = HashSet::with_capacity(total_entries);
    let mut seen_shortcuts = HashSet::new();
    for item in &manifest.sounds {
        if item.name.trim().is_empty() {
            return Err(AtlasError::Validation(
                "manifest contains sound entry with empty name".to_owned(),
            ));
        }
        validate_audio_format(&item.file_path)?;
        if !seen_ids.insert(item.id) {
            return Err(AtlasError::Validation(format!(
                "manifest contains duplicate sound ID {}",
                item.id
            )));
        }
        if let Some(shortcut) = item
            .shortcut
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !seen_shortcuts.insert(shortcut.to_owned()) {
                return Err(AtlasError::Validation(format!(
                    "manifest contains duplicate sound shortcut '{shortcut}'"
                )));
            }
        }
    }

    let mut imported = 0_usize;
    let mut skipped_existing = 0_usize;
    let mut broken_links = Vec::new();

    for item in &manifest.sounds {
        let file_exists = tokio::fs::try_exists(&item.file_path)
            .await
            .unwrap_or(false);
        if !file_exists {
            broken_links.push(item.id);
        }

        if !overwrite_existing && store.get_sound(item.id).await?.is_some() {
            skipped_existing += 1;
            continue;
        }

        let record = SoundRecord {
            id: item.id,
            name: item.name.trim().to_owned(),
            file_path: item.file_path.clone(),
            is_copied_to_library: matches!(item.import_mode, SoundImportMode::CopyToLibrary),
            size_bytes: item.size_bytes,
            duration_ms: item.duration_ms,
            category: item.category.clone(),
            description: item.description.clone(),
            is_favorite: item.is_favorite,
            shortcut: item
                .shortcut
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            registered_at: item.registered_at,
        };
        store.upsert_sound(&record).await?;
        imported += 1;
    }

    tracing::info!(
        total_entries,
        imported,
        skipped_existing,
        broken_links = broken_links.len(),
        "imported soundboard library manifest"
    );

    Ok(SoundboardRestoreReport {
        total_entries,
        imported,
        skipped_existing,
        broken_links,
    })
}

#[cfg(test)]
mod tests {
    use atlas_storage::{SqliteStorage, StorageBackend};

    use crate::{AudioFormat, SoundLinkStatus};

    use super::*;

    fn sample_item(path: std::path::PathBuf, name: &str) -> SoundItem {
        SoundItem {
            id: SoundId::new(),
            name: name.to_owned(),
            file_path: path,
            format: AudioFormat::Mp3,
            import_mode: SoundImportMode::ReferenceOriginal,
            link_status: SoundLinkStatus::Available,
            size_bytes: 1668,
            duration_ms: Some(104),
            registered_at: Utc::now(),
            category: Some("fx".to_owned()),
            description: Some("sample".to_owned()),
            is_favorite: true,
            shortcut: Some("Ctrl+Alt+1".to_owned()),
        }
    }

    #[tokio::test]
    async fn export_and_import_manifest_detects_broken_links_and_respects_overwrite() {
        let dir = tempfile::tempdir().expect("tempdir");
        let existing_mp3 = dir.path().join("present.mp3");
        let missing_mp3 = dir.path().join("gone.mp3");
        tokio::fs::write(&existing_mp3, crate::mp3_probe::minimal_silent_mp3_bytes())
            .await
            .expect("write present mp3");

        let item_ok = sample_item(existing_mp3, "Present");
        let mut item_missing = sample_item(missing_mp3, "Missing");
        item_missing.shortcut = Some("Ctrl+Alt+2".to_owned());

        let manifest_path = dir.path().join("backup").join("soundboard.json");
        export_library_manifest(
            &[item_ok.clone(), item_missing.clone()],
            &manifest_path,
            false,
        )
        .await
        .expect("export manifest");

        // Refuses overwrite when overwrite == false
        assert!(matches!(
            export_library_manifest(std::slice::from_ref(&item_ok), &manifest_path, false).await,
            Err(AtlasError::AlreadyExists { .. })
        ));

        let storage = SqliteStorage::open_in_memory().expect("sqlite");
        storage.initialize().await.expect("init");

        let report = import_library_manifest(&storage, &manifest_path, false)
            .await
            .expect("import manifest");
        assert_eq!(report.total_entries, 2);
        assert_eq!(report.imported, 2);
        assert_eq!(report.skipped_existing, 0);
        assert_eq!(report.broken_links, vec![item_missing.id]);

        // Re-import with overwrite_existing = false skips existing rows
        let report2 = import_library_manifest(&storage, &manifest_path, false)
            .await
            .expect("second import");
        assert_eq!(report2.imported, 0);
        assert_eq!(report2.skipped_existing, 2);
    }

    #[tokio::test]
    async fn import_manifest_prevalidates_all_entries_before_mutating_storage() {
        let dir = tempfile::tempdir().expect("tempdir");
        let valid_mp3 = dir.path().join("valid.mp3");
        tokio::fs::write(&valid_mp3, crate::mp3_probe::minimal_silent_mp3_bytes())
            .await
            .expect("write mp3");

        let valid_item = sample_item(valid_mp3, "ValidFirst");
        let invalid_item = sample_item(dir.path().join("bad.wav"), "InvalidSecond");

        let manifest_path = dir.path().join("invalid_manifest.json");
        export_library_manifest(&[valid_item, invalid_item], &manifest_path, true)
            .await
            .expect("export manifest");

        let storage = SqliteStorage::open_in_memory().expect("sqlite");
        storage.initialize().await.expect("init");

        let err = import_library_manifest(&storage, &manifest_path, true)
            .await
            .expect_err("manifest with non-MP3 second entry must fail");
        assert!(matches!(err, AtlasError::UnsupportedFormat(_)));

        // Storage MUST remain untouched (zero partial imports).
        let stored = storage.list_sounds(None, false).await.expect("list");
        assert!(stored.is_empty());
    }
}
