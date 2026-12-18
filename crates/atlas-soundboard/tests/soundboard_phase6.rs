//! Phase 6 integration tests for `atlas-soundboard` (spec.md Sections 11, 17.3, 18.4, 19.2).
//!
//! Covers:
//! - Default built-in sound seeding (idempotent)
//! - Custom MP3 import (`ReferenceOriginal` & `CopyToLibrary`) keeping originals untouched
//! - Non-MP3 / corrupt / text-renamed-as-MP3 rejection
//! - Playback controls: play, pause, resume, stop, stop_all, seek, volume validation, loop
//! - Concurrency limits (`Concurrent { max_voices }`) and `Exclusive` mode switching
//! - Metadata updates (favorites, category, description, shortcut uniqueness) & `play_by_shortcut`
//! - Broken-link detection on moved/deleted original MP3 + safe playback error isolation
//! - Explicit `ConsentToken` enforcement on `delete_sound` (preserving original on `ReferenceOriginal`)
//! - Soundboard library manifest backup & restore roundtrip

use atlas_core::{AtlasError, ConsentToken, EventBus};
use atlas_soundboard::{
    export_library_manifest, import_library_manifest, minimal_silent_mp3_bytes, AudioImporter,
    AudioLibrary, AudioPlayer, PlaybackMode, PlaybackOptions, PlaybackState, SoundImportMode,
    SoundLinkStatus, SoundMetadataUpdate, SoundboardPlayer, SqliteSoundLibrary,
    DELETE_SOUND_CONSENT_ACTION,
};
use atlas_storage::{SqliteStorage, StorageBackend};

#[tokio::test]
async fn default_seeding_mp3_import_modes_and_invalid_mp3_rejection() {
    let dir = tempfile::tempdir().expect("tempdir");
    let lib_dir = dir.path().join("sound_lib");
    let user_audio_dir = dir.path().join("user_audio");
    tokio::fs::create_dir_all(&user_audio_dir)
        .await
        .expect("mkdir user_audio");

    let storage = SqliteStorage::open_in_memory().expect("sqlite");
    storage.initialize().await.expect("init");
    let library = SqliteSoundLibrary::new(storage, &lib_dir).expect("library");

    // 1. Built-in default sound seeding is valid and idempotent
    let seeded1 = library.seed_default_sounds().await.expect("seed defaults");
    assert!(!seeded1.is_empty());
    let seeded2 = library
        .seed_default_sounds()
        .await
        .expect("idempotent re-seed");
    assert_eq!(seeded1.len(), seeded2.len());

    // 2. Import MP3 via ReferenceOriginal and CopyToLibrary
    let orig_ref = user_audio_dir.join("alert.mp3");
    let orig_copy = user_audio_dir.join("fanfare.mp3");
    let mp3_bytes = minimal_silent_mp3_bytes();
    tokio::fs::write(&orig_ref, mp3_bytes)
        .await
        .expect("write orig_ref");
    tokio::fs::write(&orig_copy, mp3_bytes)
        .await
        .expect("write orig_copy");

    let ref_item = library
        .import_mp3(
            &orig_ref,
            "Alert".to_owned(),
            Some("alerts".to_owned()),
            SoundImportMode::ReferenceOriginal,
        )
        .await
        .expect("import ref");
    assert_eq!(ref_item.import_mode, SoundImportMode::ReferenceOriginal);
    assert_eq!(ref_item.link_status, SoundLinkStatus::Available);
    assert!(ref_item.duration_ms.is_some());
    assert_eq!(
        tokio::fs::read(&orig_ref).await.expect("orig untouched"),
        mp3_bytes
    );

    let copy_item = library
        .import_mp3(
            &orig_copy,
            "Fanfare".to_owned(),
            Some("fx".to_owned()),
            SoundImportMode::CopyToLibrary,
        )
        .await
        .expect("import copy");
    assert_eq!(copy_item.import_mode, SoundImportMode::CopyToLibrary);
    assert_ne!(copy_item.file_path, orig_copy);
    assert!(copy_item.file_path.exists());
    assert_eq!(
        tokio::fs::read(&orig_copy).await.expect("orig untouched"),
        mp3_bytes
    );

    // 3. Reject invalid/corrupt/non-MP3 files without modifying them
    let fake_mp3 = user_audio_dir.join("fake.mp3");
    let wav_file = user_audio_dir.join("clip.wav");
    tokio::fs::write(&fake_mp3, b"plain text pretending to be mp3")
        .await
        .expect("write fake");
    tokio::fs::write(&wav_file, mp3_bytes)
        .await
        .expect("write wav");

    assert!(matches!(
        library
            .import_mp3(
                &fake_mp3,
                "Fake".to_owned(),
                None,
                SoundImportMode::ReferenceOriginal
            )
            .await,
        Err(AtlasError::UnsupportedFormat(_))
    ));
    assert!(matches!(
        library
            .import_mp3(
                &wav_file,
                "Wav".to_owned(),
                None,
                SoundImportMode::ReferenceOriginal
            )
            .await,
        Err(AtlasError::UnsupportedFormat(_))
    ));
    assert_eq!(
        tokio::fs::read(&fake_mp3).await.expect("fake untouched"),
        b"plain text pretending to be mp3"
    );
}

#[tokio::test]
async fn playback_controls_concurrency_exclusive_mode_and_shortcut_triggers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let lib_dir = dir.path().join("sound_lib");
    let storage = SqliteStorage::open_in_memory().expect("sqlite");
    storage.initialize().await.expect("init");
    let library = SqliteSoundLibrary::new(storage, &lib_dir).expect("library");

    let mut sounds = Vec::new();
    for i in 1..=3 {
        let path = dir.path().join(format!("s{i}.mp3"));
        tokio::fs::write(&path, minimal_silent_mp3_bytes())
            .await
            .expect("write mp3");
        let item = library
            .import_mp3(
                &path,
                format!("Sound {i}"),
                Some("fx".to_owned()),
                SoundImportMode::ReferenceOriginal,
            )
            .await
            .expect("import");
        sounds.push(item);
    }

    // Metadata updates: favorite + shortcut + duplicate shortcut rejection
    let updated = library
        .update_metadata(
            sounds[0].id,
            SoundMetadataUpdate {
                name: Some("Sound One".to_owned()),
                category: Some(Some("favorites".to_owned())),
                description: Some(Some("Primary trigger".to_owned())),
                is_favorite: Some(true),
                shortcut: Some(Some("Ctrl+Shift+1".to_owned())),
            },
        )
        .await
        .expect("update metadata");
    assert!(updated.is_favorite);
    assert_eq!(updated.shortcut.as_deref(), Some("Ctrl+Shift+1"));

    // Duplicate shortcut on a different sound must fail
    assert!(library
        .update_metadata(
            sounds[1].id,
            SoundMetadataUpdate {
                shortcut: Some(Some("Ctrl+Shift+1".to_owned())),
                ..SoundMetadataUpdate::default()
            },
        )
        .await
        .is_err());

    // Search sounds by query + favorites filter
    let fav_hits = library
        .search_sounds("One", Some("favorites"), true)
        .await
        .expect("search sounds");
    assert_eq!(fav_hits.len(), 1);
    assert_eq!(fav_hits[0].id, sounds[0].id);

    // Player in Concurrent { max_voices: 2 } mode
    let player =
        SoundboardPlayer::headless(library.clone(), PlaybackMode::Concurrent { max_voices: 2 })
            .expect("player")
            .with_events(EventBus::new(32));

    // Reject invalid volume
    assert!(matches!(
        player
            .play(
                sounds[0].id,
                PlaybackOptions {
                    volume: 1.5,
                    ..PlaybackOptions::default()
                }
            )
            .await,
        Err(AtlasError::Validation(_))
    ));

    // Play via shortcut + play second sound concurrently
    let triggered_id = player
        .play_by_shortcut(
            "Ctrl+Shift+1",
            PlaybackOptions {
                volume: 0.75,
                loop_enabled: true,
                position_ms: 0,
            },
        )
        .await
        .expect("play by shortcut");
    assert_eq!(triggered_id, sounds[0].id);

    player
        .play(sounds[1].id, PlaybackOptions::default())
        .await
        .expect("play second");
    assert_eq!(player.active_sounds().await.expect("active").len(), 2);

    // 3rd concurrent sound exceeds max_voices = 2
    assert!(matches!(
        player.play(sounds[2].id, PlaybackOptions::default()).await,
        Err(AtlasError::ResourceLimitExceeded(_))
    ));

    // Pause, resume, seek, set_volume
    player.pause(sounds[0].id).await.expect("pause");
    assert_eq!(
        player.voice_state(sounds[0].id).await.expect("voice").state,
        PlaybackState::Paused
    );
    player.resume(sounds[0].id).await.expect("resume");
    assert_eq!(
        player.voice_state(sounds[0].id).await.expect("voice").state,
        PlaybackState::Playing
    );
    player.seek(sounds[0].id, 50).await.expect("seek");
    assert_eq!(
        player
            .voice_state(sounds[0].id)
            .await
            .expect("voice")
            .options
            .position_ms,
        50
    );
    player
        .set_volume(sounds[0].id, 0.4)
        .await
        .expect("set volume");
    assert!(matches!(
        player.set_volume(sounds[0].id, -0.1).await,
        Err(AtlasError::Validation(_))
    ));

    // Switch to Exclusive mode: playing sound[2] stops existing sounds
    player
        .set_playback_mode(PlaybackMode::Exclusive)
        .await
        .expect("exclusive mode");
    player
        .play(sounds[2].id, PlaybackOptions::default())
        .await
        .expect("play exclusive");
    assert_eq!(
        player.active_sounds().await.expect("only sound 3"),
        vec![sounds[2].id]
    );

    // Stop & stop_all
    player.stop_all().await.expect("stop all");
    assert!(player.active_sounds().await.expect("empty").is_empty());
}

#[tokio::test]
async fn broken_links_consent_delete_and_manifest_backup_restore_roundtrip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let lib_dir = dir.path().join("sound_lib");
    let storage = SqliteStorage::open_in_memory().expect("sqlite");
    storage.initialize().await.expect("init");
    let library = SqliteSoundLibrary::new(storage, &lib_dir).expect("library");
    let player =
        SoundboardPlayer::headless(library.clone(), PlaybackMode::Exclusive).expect("player");

    let ref_mp3 = dir.path().join("external.mp3");
    let copy_mp3 = dir.path().join("source_copy.mp3");
    tokio::fs::write(&ref_mp3, minimal_silent_mp3_bytes())
        .await
        .expect("write ref");
    tokio::fs::write(&copy_mp3, minimal_silent_mp3_bytes())
        .await
        .expect("write copy");

    let ref_sound = library
        .import_mp3(
            &ref_mp3,
            "External Clip".to_owned(),
            None,
            SoundImportMode::ReferenceOriginal,
        )
        .await
        .expect("import ref");
    let copy_sound = library
        .import_mp3(
            &copy_mp3,
            "Copied Clip".to_owned(),
            None,
            SoundImportMode::CopyToLibrary,
        )
        .await
        .expect("import copy");

    // 1. Export manifest before mutating/deleting
    let manifest_path = dir.path().join("backups").join("soundboard_manifest.json");
    let listed = library.list_sounds(None).await.expect("list");
    export_library_manifest(&listed, &manifest_path, false)
        .await
        .expect("export manifest");

    // 2. Delete original external MP3 -> broken link detected & play fails cleanly
    tokio::fs::remove_file(&ref_mp3)
        .await
        .expect("remove external mp3");
    let broken = library.check_broken_links().await.expect("check broken");
    assert_eq!(broken, vec![ref_sound.id]);
    assert_eq!(
        library
            .get_sound(ref_sound.id)
            .await
            .expect("get ref")
            .expect("exists")
            .link_status,
        SoundLinkStatus::MissingSource
    );
    assert!(matches!(
        player.play(ref_sound.id, PlaybackOptions::default()).await,
        Err(AtlasError::NotFound { .. })
    ));

    // 3. ConsentToken required for delete_sound
    let wrong_consent = ConsentToken::confirm("delete_file").expect("wrong action");
    assert!(matches!(
        library.delete_sound(copy_sound.id, &wrong_consent).await,
        Err(AtlasError::ConsentRequired { .. })
    ));

    let valid_consent = ConsentToken::confirm(DELETE_SOUND_CONSENT_ACTION).expect("valid consent");
    library
        .delete_sound(copy_sound.id, &valid_consent)
        .await
        .expect("delete copied sound");
    // Copied internal file removed, original user source preserved!
    assert!(!copy_sound.file_path.exists());
    assert!(copy_mp3.exists());

    // 4. Restore manifest into a fresh SQLite storage and verify broken-link reporting
    let restored_storage = SqliteStorage::open_in_memory().expect("restored sqlite");
    restored_storage.initialize().await.expect("init restored");
    let report = import_library_manifest(&restored_storage, &manifest_path, false)
        .await
        .expect("import manifest");
    assert_eq!(report.total_entries, 2);
    assert_eq!(report.imported, 2);
    // Both ref_mp3 (deleted) and copy_sound.file_path (deleted on delete_sound) are missing now
    assert!(report.broken_links.contains(&ref_sound.id));
    assert!(report.broken_links.contains(&copy_sound.id));
}
