//! Phase 9 Stabilization & Release (`v0.1.0`) verification suite.
//!
//! Exercises:
//! - Complete v0.1.0 Definition of Done (`spec.md` Section 21, items 1–18)
//! - Security & data-safety invariants (`spec.md` Section 17.1–17.4)
//! - Scale, progressive rendering, and non-blocking async concurrency (`spec.md` Section 18)

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use atlas_bridge::{
    AtlasRuntime, CollectionsCreateRequest, ConfirmIdDeleteRequest, DbBackupRequest,
    DbRestoreRequest, DualPanelPathRequest, FilesCopyMoveRequest, FilesCreateDirRequest,
    FilesCreateFileRequest, FilesDeleteRequest, FilesListDirRequest, FilesPreviewRequest,
    FilesPropertiesRequest, GraphAddManualEdgeRequest, GraphComputeLayoutRequest,
    GraphCreateNodeRequest, GraphDeleteEdgeRequest, GraphDeleteNodeRequest, GraphSnapshotRequest,
    IndexingStartRequest, SearchQueryRequest, SettingsUpdateRequest, SoundIdRequest,
    SoundboardBackupRequest, SoundboardDeleteRequest, SoundboardImportRequest,
    SoundboardModeRequest, SoundboardRestoreRequest, SoundboardSeekRequest,
    SoundboardShortcutRequest, SoundboardUpdateRequest, SoundboardVolumeRequest, TagsCreateRequest,
    VocabBuildQuizRequest, VocabCreateDeckRequest, VocabCsvPathRequest, VocabDailyStatsRequest,
    VocabDeleteDeckRequest, VocabImportBulkRequest, VocabImportFromDeckRequest,
    VocabListWordsRequest, VocabPronounceRequest, VocabSubmitAnswerRequest, VocabUpsertWordRequest,
};
use atlas_core::{AppConfig, ExtensionId, PlatformKind, Redacted, UiLayoutMode};
use atlas_extensions::{
    ApiVersion, ExtensionHost, ExtensionKind, ExtensionManifest, ExtensionPermission,
    HOST_EXTENSION_API_VERSION,
};
use atlas_soundboard::minimal_silent_mp3_bytes;

async fn wait_for_indexing_completion(rt: &AtlasRuntime, timeout: Duration) -> u64 {
    let deadline = Instant::now() + timeout;
    loop {
        let status = rt.indexing_get_status().await.expect("indexing status");
        if status.state == "completed" {
            return status.processed;
        }
        assert!(
            status.state != "failed" && status.state != "cancelled",
            "indexing ended unexpectedly in state {}",
            status.state
        );
        assert!(
            Instant::now() < deadline,
            "timed out waiting for indexing completion; last state={:?}",
            status
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn dod_v0_1_0_full_offline_zero_ai_and_all_module_capabilities() {
    // DoD #18: MIT LICENSE present at repository root.
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");
    let license_text = tokio::fs::read_to_string(repo_root.join("LICENSE"))
        .await
        .expect("MIT LICENSE file must exist at repository root");
    assert!(license_text.contains("MIT License"));

    let dir = tempfile::tempdir().expect("tempdir");
    let data_dir = dir.path().join("data");
    let workspace = dir.path().join("workspace");
    let mut cfg = AppConfig::for_data_dir(&data_dir);
    cfg.platform = PlatformKind::Windows;
    cfg.ui_mode = UiLayoutMode::DesktopDualPanel;

    let rt = AtlasRuntime::bootstrap(cfg.clone(), workspace.clone())
        .await
        .expect("bootstrap");

    // DoD #1 & #10: Offline & AI-independent execution.
    let info = rt.get_app_info().await.expect("app info");
    assert_eq!(info.version, "0.1.0");
    assert!(!info.ai_enabled);
    assert!(!info.ai_status.implemented);
    assert!(!info.sync_status.implemented);
    assert!(info.dual_panel_supported);

    let home = rt.get_home_summary().await.expect("home summary");
    assert_eq!(home.modules.len(), 8);
    assert!(home.modules.iter().all(|m| m.health == "running"));

    // DoD #2 & #3: Files + Explorer + accurate Copy/Move ConflictPolicy::Skip + Dual Panel.
    let folder_a = rt
        .files_create_dir(FilesCreateDirRequest {
            parent_path: workspace.display().to_string(),
            name: "alpha".to_owned(),
        })
        .await
        .expect("create alpha");
    let folder_b = rt
        .files_create_dir(FilesCreateDirRequest {
            parent_path: workspace.display().to_string(),
            name: "beta".to_owned(),
        })
        .await
        .expect("create beta");

    let doc = rt
        .files_create_file(FilesCreateFileRequest {
            parent_path: folder_a.path.clone(),
            name: "guide.md".to_owned(),
            content: Some("# Atlas Guide\nLocal-First knowledge management.\n".to_owned()),
        })
        .await
        .expect("create guide.md");

    let first_copy = rt
        .files_copy(FilesCopyMoveRequest {
            source_path: doc.path.clone(),
            target_dir: folder_b.path.clone(),
            conflict_policy: Some("skip".to_owned()),
        })
        .await
        .expect("first copy");
    assert!(!first_copy.skipped);

    let second_copy = rt
        .files_copy(FilesCopyMoveRequest {
            source_path: doc.path.clone(),
            target_dir: folder_b.path.clone(),
            conflict_policy: Some("skip".to_owned()),
        })
        .await
        .expect("second skip copy");
    assert!(second_copy.skipped);

    let move_skip = rt
        .files_move(FilesCopyMoveRequest {
            source_path: doc.path.clone(),
            target_dir: folder_b.path.clone(),
            conflict_policy: Some("skip".to_owned()),
        })
        .await
        .expect("skip move");
    assert!(move_skip.skipped);
    assert!(tokio::fs::try_exists(&doc.path)
        .await
        .expect("src still exists"));

    let preview = rt
        .files_preview(FilesPreviewRequest {
            path: doc.path.clone(),
        })
        .await
        .expect("preview");
    assert_eq!(preview.kind, "markdown");
    let props = rt
        .files_properties(FilesPropertiesRequest {
            path: doc.path.clone(),
            compute_hash: Some(true),
        })
        .await
        .expect("props");
    assert!(props.sha256.is_some());

    let dp = rt.dual_panel_get_state().await.expect("dp state");
    assert!(dp.supported);
    let dp = rt
        .dual_panel_navigate(DualPanelPathRequest {
            side: "left".to_owned(),
            path: folder_a.path.clone(),
        })
        .await
        .expect("dp nav");
    assert_eq!(dp.active_side, "left");

    // DoD #4, #5, #6: Indexing + Content Search + Automatic change verification.
    rt.indexing_start(IndexingStartRequest { roots: None })
        .await
        .expect("start indexing");
    let processed = wait_for_indexing_completion(&rt, Duration::from_secs(10)).await;
    assert!(processed >= 2);

    let search_hit = rt
        .search_query(SearchQueryRequest {
            query: "Local-First".to_owned(),
            ..SearchQueryRequest::default()
        })
        .await
        .expect("search initial");
    assert!(search_hit.total_hits >= 1);

    // Modify one file and remove its copy directly on disk, then reconcile via indexing_verify.
    tokio::fs::write(
        &doc.path,
        "# Atlas Guide\nUpdated local keyword: quasar_signal_2026.\n",
    )
    .await
    .expect("modify doc");
    tokio::fs::remove_file(&first_copy.destination_path)
        .await
        .expect("remove copied doc");
    let verify = rt.indexing_verify().await.expect("indexing verify");
    assert!(verify.missing_removed >= 1);
    assert!(verify.stale_reindexed >= 1);

    let updated_hit = rt
        .search_query(SearchQueryRequest {
            query: "quasar_signal_2026".to_owned(),
            ..SearchQueryRequest::default()
        })
        .await
        .expect("search updated");
    assert!(updated_hit.total_hits >= 1);

    // DoD #7 & #8: 2D Knowledge Graph + Auto & Protected Manual Links.
    let node_a = rt
        .graph_create_node(GraphCreateNodeRequest {
            kind: "note".to_owned(),
            label: "Architecture".to_owned(),
            target_ref: None,
        })
        .await
        .expect("node_a");
    let node_b = rt
        .graph_create_node(GraphCreateNodeRequest {
            kind: "document".to_owned(),
            label: "Release Plan".to_owned(),
            target_ref: None,
        })
        .await
        .expect("node_b");
    let manual = rt
        .graph_add_manual_edge(GraphAddManualEdgeRequest {
            source_id: node_a.id.clone(),
            target_id: node_b.id.clone(),
            kind: "user_defined".to_owned(),
        })
        .await
        .expect("manual edge");
    assert_eq!(manual.provenance, "manual");

    let recomputed = rt.graph_recompute_auto_links().await.expect("recompute");
    assert!(recomputed.manual_edges_preserved >= 1);

    let layout = rt
        .graph_compute_layout(GraphComputeLayoutRequest {
            width: Some(900.0),
            height: Some(600.0),
            iterations: Some(20),
        })
        .await
        .expect("compute layout");
    assert!(layout
        .nodes
        .iter()
        .all(|n| n.x.is_finite() && n.y.is_finite()));
    assert!(layout
        .edges
        .iter()
        .any(|e| e.id == manual.id && e.provenance == "manual"));

    // DoD #11 & #12: Soundboard MP3 import (both modes), playback controls, broken-link detection, backup/restore.
    let ref_mp3 = workspace.join("ref_tone.mp3");
    let copy_mp3 = workspace.join("copy_tone.mp3");
    tokio::fs::write(&ref_mp3, minimal_silent_mp3_bytes())
        .await
        .expect("write ref mp3");
    tokio::fs::write(&copy_mp3, minimal_silent_mp3_bytes())
        .await
        .expect("write copy mp3");

    let snd_ref = rt
        .soundboard_import_mp3(SoundboardImportRequest {
            source_path: ref_mp3.display().to_string(),
            name: Some("RefTone".to_owned()),
            category: Some("Alerts".to_owned()),
            import_mode: "reference_original".to_owned(),
            shortcut: Some("Ctrl+Alt+8".to_owned()),
        })
        .await
        .expect("import ref");
    let snd_copy = rt
        .soundboard_import_mp3(SoundboardImportRequest {
            source_path: copy_mp3.display().to_string(),
            name: Some("CopyTone".to_owned()),
            category: Some("FX".to_owned()),
            import_mode: "copy_to_library".to_owned(),
            shortcut: Some("Ctrl+Alt+9".to_owned()),
        })
        .await
        .expect("import copy");

    let st = rt
        .soundboard_play(SoundIdRequest {
            id: snd_copy.id.clone(),
        })
        .await
        .expect("play");
    assert_eq!(st.active_tracks.len(), 1);
    let _ = rt
        .soundboard_pause(SoundIdRequest {
            id: snd_copy.id.clone(),
        })
        .await
        .expect("pause");
    let _ = rt
        .soundboard_play(SoundIdRequest {
            id: snd_copy.id.clone(),
        })
        .await
        .expect("resume");
    let _ = rt
        .soundboard_seek(SoundboardSeekRequest {
            id: snd_copy.id.clone(),
            position_ms: 25,
        })
        .await
        .expect("seek");
    let _ = rt
        .soundboard_set_volume(SoundboardVolumeRequest {
            id: snd_copy.id.clone(),
            volume: 0.65,
        })
        .await
        .expect("volume");
    let _ = rt
        .soundboard_update(SoundboardUpdateRequest {
            id: snd_copy.id.clone(),
            name: None,
            category: None,
            volume: Some(0.65),
            loop_enabled: Some(true),
            shortcut: None,
        })
        .await
        .expect("loop update");
    let excl = rt
        .soundboard_set_mode(SoundboardModeRequest {
            mode: "exclusive".to_owned(),
        })
        .await
        .expect("exclusive");
    assert_eq!(excl.mode, "exclusive");
    let trig = rt
        .soundboard_trigger_shortcut(SoundboardShortcutRequest {
            shortcut: "Ctrl+Alt+9".to_owned(),
        })
        .await
        .expect("shortcut");
    assert_eq!(trig.active_tracks.len(), 1);
    let stopped = rt.soundboard_stop_all().await.expect("stop all");
    assert!(stopped.active_tracks.is_empty());

    // Simulate missing referenced MP3 -> broken link cleanly detected without crashing.
    tokio::fs::remove_file(&ref_mp3)
        .await
        .expect("remove ref mp3");
    let sb_list = rt.soundboard_list().await.expect("sb list");
    let broken_item = sb_list
        .sounds
        .iter()
        .find(|s| s.id == snd_ref.id)
        .expect("ref sound present");
    assert!(broken_item.is_broken);

    let sb_bak = data_dir.join("backups").join("sb_release.json");
    let _ = rt
        .soundboard_backup(SoundboardBackupRequest {
            destination_path: sb_bak.display().to_string(),
        })
        .await
        .expect("sb backup");
    let sb_rest = rt
        .soundboard_restore(SoundboardRestoreRequest {
            manifest_path: sb_bak.display().to_string(),
            overwrite_existing: false,
        })
        .await
        .expect("sb restore");
    assert!(sb_rest.broken_links.contains(&snd_ref.id));

    // DoD #13, #14, #15, #16: Vocabulary decks, 4 import paths, 5 modes, wrong answers, SRS, stats persistence.
    let deck = rt
        .vocab_create_deck(VocabCreateDeckRequest {
            name: "Release Core".to_owned(),
            description: Some("v0.1.0 study set".to_owned()),
        })
        .await
        .expect("create deck");
    let w_manual = rt
        .vocab_add_word(VocabUpsertWordRequest {
            id: None,
            deck_id: deck.id.clone(),
            word: "deterministic".to_owned(),
            meaning: "결정론적인".to_owned(),
            pronunciation: None,
            example: Some("Deterministic layout.".to_owned()),
            part_of_speech: Some("adjective".to_owned()),
            memo: None,
            difficulty: Some("medium".to_owned()),
        })
        .await
        .expect("manual add");
    let bulk_rep = rt
        .vocab_import_bulk(VocabImportBulkRequest {
            deck_id: deck.id.clone(),
            raw_lines:
                "resilient, 회복력 있는\ninvalid_line_no_sep\nmodular - 모듈식의\nconcise, 간결한"
                    .to_owned(),
        })
        .await
        .expect("bulk import");
    assert_eq!(bulk_rep.imported_count, 3);
    assert_eq!(bulk_rep.invalid_rows, vec![2]);

    let csv_file = data_dir.join("backups").join("release_vocab.csv");
    let exp = rt
        .vocab_export_csv(VocabCsvPathRequest {
            deck_id: deck.id.clone(),
            csv_path: csv_file.display().to_string(),
        })
        .await
        .expect("export csv");
    assert_eq!(exp.exported_count, 4);

    let deck_copy = rt
        .vocab_create_deck(VocabCreateDeckRequest {
            name: "Imported Copy".to_owned(),
            description: None,
        })
        .await
        .expect("deck copy");
    let from_deck = rt
        .vocab_import_from_deck(VocabImportFromDeckRequest {
            source_deck_id: deck.id.clone(),
            target_deck_id: deck_copy.id.clone(),
        })
        .await
        .expect("import from deck");
    assert_eq!(from_deck.imported_count, 4);
    let csv_dup = rt
        .vocab_import_csv(VocabCsvPathRequest {
            deck_id: deck_copy.id.clone(),
            csv_path: csv_file.display().to_string(),
        })
        .await
        .expect("reimport csv");
    assert_eq!(csv_dup.duplicate_words.len(), 4);

    // Exercise all 5 study modes: flashcard, multiple_choice, subjective, random, wrong_answer_review.
    for mode in ["flashcard", "multiple_choice", "subjective", "random"] {
        let qs = rt
            .vocab_build_quiz(VocabBuildQuizRequest {
                deck_id: deck.id.clone(),
                mode: mode.to_owned(),
                count: 4,
            })
            .await
            .expect("build quiz");
        assert!(!qs.is_empty());
    }

    // Wrong subjective answer records wrong_count and enables wrong_answer_review.
    let wrong = rt
        .vocab_submit_answer(VocabSubmitAnswerRequest {
            vocabulary_id: w_manual.id.clone(),
            mode: "subjective".to_owned(),
            user_answer: Some("오답".to_owned()),
            memorized: None,
        })
        .await
        .expect("wrong answer");
    assert!(!wrong.is_correct);
    assert_eq!(wrong.schedule.wrong_count, 1);

    let wrong_review = rt
        .vocab_build_quiz(VocabBuildQuizRequest {
            deck_id: deck.id.clone(),
            mode: "wrong_answer_review".to_owned(),
            count: 5,
        })
        .await
        .expect("wrong answer review");
    assert!(wrong_review.iter().any(|q| q.vocabulary_id == w_manual.id));

    // Correct answer advances SRS streak.
    let correct = rt
        .vocab_submit_answer(VocabSubmitAnswerRequest {
            vocabulary_id: w_manual.id.clone(),
            mode: "multiple_choice".to_owned(),
            user_answer: Some("결정론적인".to_owned()),
            memorized: None,
        })
        .await
        .expect("correct answer");
    assert!(correct.is_correct);
    assert_eq!(correct.schedule.streak, 1);

    let pron = rt
        .vocab_pronounce_offline(VocabPronounceRequest {
            word: "deterministic".to_owned(),
        })
        .await
        .expect("offline pronounce");
    assert!(pron.spoken);

    // DoD #9: DB backup, mutation, consent-gated restore, and reopen persistence.
    let _ = rt
        .settings_update(SettingsUpdateRequest {
            theme: Some("dark".to_owned()),
            max_concurrency: Some(3),
            max_file_size_mb: Some(64),
            ..SettingsUpdateRequest::default()
        })
        .await
        .expect("update settings");

    let db_bak = data_dir.join("backups").join("release_db.db");
    let bak = rt
        .settings_db_backup(DbBackupRequest {
            destination_path: db_bak.display().to_string(),
        })
        .await
        .expect("db backup");
    assert!(bak.backed_up);

    let _ = rt
        .settings_update(SettingsUpdateRequest {
            theme: Some("light".to_owned()),
            ..SettingsUpdateRequest::default()
        })
        .await
        .expect("mutate theme");

    let rest = rt
        .settings_db_restore(DbRestoreRequest {
            backup_path: db_bak.display().to_string(),
            confirmed: true,
        })
        .await
        .expect("db restore");
    assert!(rest.restored && rest.integrity_ok);
    assert_eq!(rt.settings_get().await.expect("reloaded").theme, "dark");

    rt.shutdown().await.expect("first shutdown");
    drop(rt);

    // Reopen runtime from same data_dir and verify learning records & settings survived.
    let rt2 = AtlasRuntime::bootstrap(cfg, workspace)
        .await
        .expect("reopen bootstrap");
    let reopened_settings = rt2.settings_get().await.expect("reopened settings");
    assert_eq!(reopened_settings.theme, "dark");
    assert_eq!(reopened_settings.max_concurrency, 3);
    assert_eq!(reopened_settings.max_file_size_mb, 64);

    let reopened_stats = rt2
        .vocab_daily_stats(VocabDailyStatsRequest::default())
        .await
        .expect("reopened stats");
    assert_eq!(reopened_stats.words_studied, 1);
    assert_eq!(reopened_stats.correct_count, 1);
    assert_eq!(reopened_stats.wrong_count, 1);
    assert_eq!(reopened_stats.consecutive_days, 1);

    rt2.shutdown().await.expect("second shutdown");
}

#[tokio::test]
async fn security_all_layers_consent_paths_extensions_and_redaction() {
    // Sec 17.4: Redacted wrapper never exposes user content in Debug/Display.
    let secret = Redacted::new("private_user_diary_secret_token".to_owned());
    assert!(!format!("{secret:?}").contains("private_user_diary_secret_token"));
    assert!(!format!("{secret}").contains("private_user_diary_secret_token"));

    let dir = tempfile::tempdir().expect("tempdir");
    let data_dir = dir.path().join("data");
    let workspace = dir.path().join("workspace");
    let mut cfg = AppConfig::for_data_dir(&data_dir);
    cfg.platform = PlatformKind::Linux;

    let rt = AtlasRuntime::bootstrap(cfg.clone(), workspace.clone())
        .await
        .expect("bootstrap");

    // Prepare entities to test ALL 9 destructive consent gates.
    let f = rt
        .files_create_file(FilesCreateFileRequest {
            parent_path: workspace.display().to_string(),
            name: "protected.txt".to_owned(),
            content: Some("keep".to_owned()),
        })
        .await
        .expect("file");
    let n1 = rt
        .graph_create_node(GraphCreateNodeRequest {
            kind: "note".to_owned(),
            label: "N1".to_owned(),
            target_ref: None,
        })
        .await
        .expect("n1");
    let n2 = rt
        .graph_create_node(GraphCreateNodeRequest {
            kind: "note".to_owned(),
            label: "N2".to_owned(),
            target_ref: None,
        })
        .await
        .expect("n2");
    let edge = rt
        .graph_add_manual_edge(GraphAddManualEdgeRequest {
            source_id: n1.id.clone(),
            target_id: n2.id.clone(),
            kind: "related".to_owned(),
        })
        .await
        .expect("edge");
    let col = rt
        .collections_create(CollectionsCreateRequest {
            name: "C1".to_owned(),
            description: None,
        })
        .await
        .expect("col");
    let tag = rt
        .tags_create(TagsCreateRequest {
            name: "T1".to_owned(),
            color: None,
        })
        .await
        .expect("tag");
    let sb = rt.soundboard_list().await.expect("sb");
    let sound_id = sb.sounds[0].id.clone();
    let deck = rt
        .vocab_create_deck(VocabCreateDeckRequest {
            name: "D1".to_owned(),
            description: None,
        })
        .await
        .expect("deck");
    let word = rt
        .vocab_add_word(VocabUpsertWordRequest {
            id: None,
            deck_id: deck.id.clone(),
            word: "secure".to_owned(),
            meaning: "안전한".to_owned(),
            pronunciation: None,
            example: None,
            part_of_speech: None,
            memo: None,
            difficulty: None,
        })
        .await
        .expect("word");
    let db_bak = data_dir.join("backups").join("sec.db");
    rt.settings_db_backup(DbBackupRequest {
        destination_path: db_bak.display().to_string(),
    })
    .await
    .expect("backup");

    // All 9 destructive commands MUST fail with `consent_required` when confirmed == false.
    assert_eq!(
        rt.files_delete(FilesDeleteRequest {
            path: f.path.clone(),
            to_trash: true,
            confirmed: false,
        })
        .await
        .unwrap_err()
        .code,
        "consent_required"
    );
    assert_eq!(
        rt.graph_delete_node(GraphDeleteNodeRequest {
            node_id: n1.id.clone(),
            confirmed: false,
        })
        .await
        .unwrap_err()
        .code,
        "consent_required"
    );
    assert_eq!(
        rt.graph_delete_edge(GraphDeleteEdgeRequest {
            edge_id: edge.id.clone(),
            confirmed: false,
        })
        .await
        .unwrap_err()
        .code,
        "consent_required"
    );
    assert_eq!(
        rt.collections_delete(ConfirmIdDeleteRequest {
            id: col.id.clone(),
            confirmed: false,
        })
        .await
        .unwrap_err()
        .code,
        "consent_required"
    );
    assert_eq!(
        rt.tags_delete(ConfirmIdDeleteRequest {
            id: tag.id.clone(),
            confirmed: false,
        })
        .await
        .unwrap_err()
        .code,
        "consent_required"
    );
    assert_eq!(
        rt.soundboard_delete(SoundboardDeleteRequest {
            id: sound_id,
            delete_copied_file: Some(false),
            confirmed: false,
        })
        .await
        .unwrap_err()
        .code,
        "consent_required"
    );
    assert_eq!(
        rt.vocab_delete_deck(VocabDeleteDeckRequest {
            deck_id: deck.id.clone(),
            confirmed: false,
        })
        .await
        .unwrap_err()
        .code,
        "consent_required"
    );
    assert_eq!(
        rt.vocab_delete_word(ConfirmIdDeleteRequest {
            id: word.id.clone(),
            confirmed: false,
        })
        .await
        .unwrap_err()
        .code,
        "consent_required"
    );
    assert_eq!(
        rt.settings_db_restore(DbRestoreRequest {
            backup_path: db_bak.display().to_string(),
            confirmed: false,
        })
        .await
        .unwrap_err()
        .code,
        "consent_required"
    );

    // NUL byte & traversal attacks in Files and Dual Panel MUST return `path_violation`.
    assert_eq!(
        rt.files_list_dir(FilesListDirRequest {
            path: workspace.join("..").join("data").display().to_string(),
            ..FilesListDirRequest::default()
        })
        .await
        .unwrap_err()
        .code,
        "path_violation"
    );
    assert_eq!(
        rt.files_preview(FilesPreviewRequest {
            path: format!("{}\0evil.txt", workspace.display()),
        })
        .await
        .unwrap_err()
        .code,
        "path_violation"
    );
    assert_eq!(
        rt.dual_panel_navigate(DualPanelPathRequest {
            side: "left".to_owned(),
            path: dir.path().display().to_string(),
        })
        .await
        .unwrap_err()
        .code,
        "path_violation"
    );

    // Sec 14.3 & 22: ExtensionHost blocks unverified, incompatible API, ungranted, and GPL plugins.
    let mut perms = BTreeSet::new();
    perms.insert(ExtensionPermission::ReadFileMetadata);
    let base_manifest = ExtensionManifest {
        id: ExtensionId::new(),
        name: "verified-ext".to_owned(),
        version: "0.1.0".to_owned(),
        required_api_version: HOST_EXTENSION_API_VERSION,
        kind: ExtensionKind::FilePreview,
        requested_permissions: perms.clone(),
        granted_permissions: perms,
        security_verified: true,
        license: "MIT".to_owned(),
    };

    assert!(rt
        .extension_host()
        .register_manifest(ExtensionManifest {
            id: ExtensionId::new(),
            security_verified: false,
            ..base_manifest.clone()
        })
        .await
        .is_err());
    assert!(rt
        .extension_host()
        .register_manifest(ExtensionManifest {
            id: ExtensionId::new(),
            required_api_version: ApiVersion {
                major: 2,
                minor: 0,
                patch: 0,
            },
            ..base_manifest.clone()
        })
        .await
        .is_err());
    assert!(rt
        .extension_host()
        .register_manifest(ExtensionManifest {
            id: ExtensionId::new(),
            granted_permissions: BTreeSet::new(),
            ..base_manifest.clone()
        })
        .await
        .is_err());
    assert!(rt
        .extension_host()
        .register_manifest(ExtensionManifest {
            id: ExtensionId::new(),
            license: "GPL-3.0-only".to_owned(),
            ..base_manifest.clone()
        })
        .await
        .is_err());
    rt.extension_host()
        .register_manifest(base_manifest)
        .await
        .expect("verified MIT extension allowed");

    rt.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn performance_scale_500_files_nodes_progressive_graph_and_non_blocking_async() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data_dir = dir.path().join("data");
    let workspace = dir.path().join("workspace");
    tokio::fs::create_dir_all(&workspace)
        .await
        .expect("workspace");

    // Seed 500 local markdown files across 10 folders before bootstrap.
    for bucket in 0..10 {
        let sub = workspace.join(format!("bucket_{bucket:02}"));
        tokio::fs::create_dir_all(&sub).await.expect("sub");
        for idx in 0..50 {
            let num = bucket * 50 + idx;
            let content = format!(
                "# Document {num}\nAtlas scale smoke test payload for item_{num:03} in bucket_{bucket:02}.\n"
            );
            tokio::fs::write(sub.join(format!("doc_{num:03}.md")), content)
                .await
                .expect("write doc");
        }
    }

    let mut cfg = AppConfig::for_data_dir(&data_dir);
    cfg.platform = PlatformKind::Linux;
    let rt = AtlasRuntime::bootstrap(cfg, workspace.clone())
        .await
        .expect("bootstrap");

    let idx_started = Instant::now();
    rt.indexing_start(IndexingStartRequest { roots: None })
        .await
        .expect("start 500-file index");
    let processed = wait_for_indexing_completion(&rt, Duration::from_secs(30)).await;
    let idx_elapsed = idx_started.elapsed();
    assert!(
        processed >= 500,
        "expected >= 500 indexed files, got {processed}"
    );
    assert!(
        idx_elapsed < Duration::from_secs(30),
        "500-file indexing exceeded 30s budget: {idx_elapsed:?}"
    );

    // Progressive graph snapshot cap (spec.md 18.3): >= 500 nodes truncated cleanly to 250.
    let snap = rt
        .graph_get_snapshot(GraphSnapshotRequest {
            query: None,
            node_kinds: None,
            max_nodes: Some(250),
        })
        .await
        .expect("progressive graph snapshot");
    assert!(
        snap.total_nodes >= 500,
        "expected >= 500 graph nodes, got {}",
        snap.total_nodes
    );
    assert_eq!(snap.nodes.len(), 250);
    assert!(snap.truncated);

    // Bulk-import 200 vocabulary words for scale search check (spec.md 18.5).
    let deck = rt
        .vocab_create_deck(VocabCreateDeckRequest {
            name: "Scale 200".to_owned(),
            description: None,
        })
        .await
        .expect("scale deck");
    let mut lines = String::new();
    for i in 0..200 {
        lines.push_str(&format!("term_{i:03}, 뜻_{i:03}\n"));
    }
    let vocab_rep = rt
        .vocab_import_bulk(VocabImportBulkRequest {
            deck_id: deck.id.clone(),
            raw_lines: lines,
        })
        .await
        .expect("bulk 200");
    assert_eq!(vocab_rep.imported_count, 200);

    // Verify non-blocking concurrent async requests across all subsystems simultaneously (spec.md 18.1).
    let concurrent_start = Instant::now();
    let (search_res, list_res, vocab_res, graph_res, home_res) = tokio::join!(
        rt.search_query(SearchQueryRequest {
            query: "item_499".to_owned(),
            ..SearchQueryRequest::default()
        }),
        rt.files_list_dir(FilesListDirRequest {
            path: workspace.display().to_string(),
            ..FilesListDirRequest::default()
        }),
        rt.vocab_list_words(VocabListWordsRequest {
            deck_id: Some(deck.id.clone()),
            query: Some("term_199".to_owned()),
        }),
        rt.graph_compute_layout(GraphComputeLayoutRequest {
            width: Some(1200.0),
            height: Some(800.0),
            iterations: Some(10),
        }),
        rt.get_home_summary(),
    );

    let search_res = search_res.expect("concurrent search");
    assert!(search_res.total_hits >= 1);
    let list_res = list_res.expect("concurrent list_dir");
    assert_eq!(list_res.total_count, 10);
    let vocab_res = vocab_res.expect("concurrent vocab search");
    assert_eq!(vocab_res.len(), 1);
    let graph_res = graph_res.expect("concurrent graph layout");
    assert!(graph_res
        .nodes
        .iter()
        .all(|n| n.x.is_finite() && n.y.is_finite()));
    let home_res = home_res.expect("concurrent home summary");
    assert!(home_res.stats.total_files >= 500);
    assert_eq!(home_res.stats.total_words, 200);
    assert!(
        concurrent_start.elapsed() < Duration::from_secs(15),
        "concurrent async batch exceeded 15s budget"
    );

    rt.shutdown().await.expect("shutdown");
}
