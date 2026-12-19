//! End-to-end headless integration tests for `atlas-bridge` across all 10 Atlas UI screens,
//! consent boundaries, Android Dual Panel guards, and Local-First invariants.

use std::collections::BTreeSet;
use std::time::Duration;

use atlas_bridge::{
    AtlasRuntime, CollectionAddItemRequest, CollectionItemsRequest, CollectionRemoveItemRequest,
    CollectionsCreateRequest, ConfirmIdDeleteRequest, DbBackupRequest, DbRestoreRequest,
    DualPanelCloseTabRequest, DualPanelPathRequest, DualPanelSetActiveRequest,
    DualPanelTransferRequest, FilesCopyMoveRequest, FilesCreateDirRequest, FilesCreateFileRequest,
    FilesDeleteRequest, FilesFindDuplicatesRequest, FilesListDirRequest, FilesPreviewRequest,
    FilesPropertiesRequest, FilesRenameRequest, FilesToggleFavoriteRequest,
    GraphAddManualEdgeRequest, GraphComputeLayoutRequest, GraphCreateNodeRequest,
    GraphDeleteEdgeRequest, GraphDeleteNodeRequest, GraphSaveLayoutRequest, GraphSnapshotRequest,
    IndexingStartRequest, NodeLayoutPositionDto, SearchQueryRequest, SettingsUpdateRequest,
    SoundIdRequest, SoundboardBackupRequest, SoundboardDeleteRequest, SoundboardImportRequest,
    SoundboardModeRequest, SoundboardRestoreRequest, SoundboardSeekRequest,
    SoundboardShortcutRequest, SoundboardUpdateRequest, SoundboardVolumeRequest, TagsCreateRequest,
    VocabBackupRequest, VocabBuildQuizRequest, VocabCreateDeckRequest, VocabCsvPathRequest,
    VocabDailyStatsRequest, VocabDeleteDeckRequest, VocabImportBulkRequest,
    VocabImportFromDeckRequest, VocabListWordsRequest, VocabPronounceRequest,
    VocabRenameDeckRequest, VocabRestoreRequest, VocabSubmitAnswerRequest, VocabUpsertWordRequest,
};
use atlas_core::{AppConfig, ExtensionId, PlatformKind, UiLayoutMode};
use atlas_extensions::{
    ExtensionHost, ExtensionKind, ExtensionManifest, ExtensionPermission,
    HOST_EXTENSION_API_VERSION,
};
use atlas_soundboard::minimal_silent_mp3_bytes;

#[tokio::test]
async fn full_ten_screen_runtime_end_to_end() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data_dir = dir.path().join("data");
    let workspace = dir.path().join("workspace");
    let mut cfg = AppConfig::for_data_dir(&data_dir);
    cfg.platform = PlatformKind::Linux;
    cfg.ui_mode = UiLayoutMode::DesktopDualPanel;

    let rt = AtlasRuntime::bootstrap(cfg, workspace.clone())
        .await
        .expect("bootstrap");

    // 1. Home & System info
    let info = rt.get_app_info().await.expect("app_info");
    assert_eq!(info.version, "0.1.0");
    assert!(info.dual_panel_supported);
    assert!(!info.ai_enabled);
    assert!(!info.sync_status.implemented);
    assert!(!info.ai_status.implemented);

    let home = rt.get_home_summary().await.expect("home");
    assert_eq!(home.modules.len(), 8);
    assert!(home.modules.iter().all(|m| m.health == "running"));
    assert!(home.stats.total_sounds >= 2); // seeded built-ins

    // 2. Files + Favorites + Preview + Properties + Duplicates + Consent-gated delete
    let docs_dir = rt
        .files_create_dir(FilesCreateDirRequest {
            parent_path: workspace.display().to_string(),
            name: "docs".to_owned(),
        })
        .await
        .expect("create dir");
    let note_a = rt
        .files_create_file(FilesCreateFileRequest {
            parent_path: docs_dir.path.clone(),
            name: "alpha.md".to_owned(),
            content: Some("# Alpha\nLinks to [[Beta]] and hello world.".to_owned()),
        })
        .await
        .expect("create alpha.md");
    assert_eq!(
        rt.files_create_file(FilesCreateFileRequest {
            parent_path: docs_dir.path.clone(),
            name: "alpha.md".to_owned(),
            content: Some("overwrite attempt".to_owned()),
        })
        .await
        .expect_err("duplicate create_file must fail")
        .code,
        "already_exists"
    );
    let docs2_dir = rt
        .files_create_dir(FilesCreateDirRequest {
            parent_path: workspace.display().to_string(),
            name: "docs2".to_owned(),
        })
        .await
        .expect("create docs2");
    let _dup = rt
        .files_copy(FilesCopyMoveRequest {
            source_path: note_a.path.clone(),
            target_dir: docs2_dir.path.clone(),
            conflict_policy: Some("rename".to_owned()),
        })
        .await
        .expect("copy dup");

    let listing = rt
        .files_list_dir(FilesListDirRequest {
            path: docs_dir.path.clone(),
            sort_by: Some("name".to_owned()),
            descending: Some(false),
            filter_query: None,
            include_hidden: Some(false),
        })
        .await
        .expect("list_dir");
    assert_eq!(listing.total_count, 1);

    let preview = rt
        .files_preview(FilesPreviewRequest {
            path: note_a.path.clone(),
        })
        .await
        .expect("preview");
    assert_eq!(preview.kind, "markdown");
    assert!(preview
        .text_content
        .as_deref()
        .unwrap_or("")
        .contains("Alpha"));

    let props = rt
        .files_properties(FilesPropertiesRequest {
            path: note_a.path.clone(),
            compute_hash: Some(true),
        })
        .await
        .expect("properties");
    assert!(props.sha256.is_some());

    let dup_groups = rt
        .files_find_duplicates(FilesFindDuplicatesRequest {
            root_path: workspace.display().to_string(),
        })
        .await
        .expect("duplicates");
    assert_eq!(dup_groups.len(), 1);
    assert_eq!(dup_groups[0].paths.len(), 2);

    let fav_res = rt
        .files_toggle_favorite(FilesToggleFavoriteRequest {
            path: docs_dir.path.clone(),
            label: Some("Docs".to_owned()),
        })
        .await
        .expect("toggle fav");
    assert!(fav_res.is_favorite);
    assert_eq!(fav_res.favorites.len(), 1);

    // Unconfirmed delete MUST fail with consent_required
    let denied = rt
        .files_delete(FilesDeleteRequest {
            path: note_a.path.clone(),
            to_trash: true,
            confirmed: false,
        })
        .await
        .expect_err("unconfirmed delete must fail");
    assert_eq!(denied.code, "consent_required");

    // Rename + confirmed trash delete on temp file
    let temp_f = rt
        .files_create_file(FilesCreateFileRequest {
            parent_path: docs_dir.path.clone(),
            name: "temp.txt".to_owned(),
            content: Some("temp".to_owned()),
        })
        .await
        .expect("temp");
    let renamed = rt
        .files_rename(FilesRenameRequest {
            path: temp_f.path,
            new_name: "temp2.txt".to_owned(),
        })
        .await
        .expect("rename");
    let del_ok = rt
        .files_delete(FilesDeleteRequest {
            path: renamed.path,
            to_trash: true,
            confirmed: true,
        })
        .await
        .expect("confirmed delete");
    assert!(del_ok.deleted);
    assert!(del_ok.trashed_id.is_some());

    // 3. Dual Panel (Desktop)
    let dp_state = rt.dual_panel_get_state().await.expect("dp state");
    assert!(dp_state.supported);
    let dp_state = rt
        .dual_panel_open_tab(DualPanelPathRequest {
            side: "left".to_owned(),
            path: docs_dir.path.clone(),
        })
        .await
        .expect("open tab");
    assert_eq!(dp_state.left_tabs.len(), 2);
    let dp_state = rt
        .dual_panel_navigate(DualPanelPathRequest {
            side: "right".to_owned(),
            path: workspace.display().to_string(),
        })
        .await
        .expect("navigate right");
    assert_eq!(dp_state.active_side, "right");
    let _ = rt
        .dual_panel_set_active(DualPanelSetActiveRequest {
            side: "left".to_owned(),
            tab_index: Some(1),
        })
        .await
        .expect("set active");
    let xfer = rt
        .dual_panel_transfer(DualPanelTransferRequest {
            source_path: note_a.path.clone(),
            source_side: "left".to_owned(),
            operation: "copy".to_owned(),
            conflict_policy: Some("rename".to_owned()),
        })
        .await
        .expect("dp transfer");
    assert!(!xfer.skipped);
    let dp_after_close = rt
        .dual_panel_close_tab(DualPanelCloseTabRequest {
            side: "left".to_owned(),
            index: 1,
        })
        .await
        .expect("close tab");
    assert_eq!(dp_after_close.left_tabs.len(), 1);

    // 4. Indexing Monitor + Search + Knowledge Graph + Collections/Tags
    let _idx = rt
        .indexing_start(IndexingStartRequest {
            roots: Some(vec![workspace.display().to_string()]),
        })
        .await
        .expect("index start");
    // Wait briefly for tiny workspace indexing job to finish
    for _ in 0..40 {
        let st = rt.indexing_get_status().await.expect("idx status");
        if st.state == "completed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let idx_done = rt.indexing_get_status().await.expect("idx final");
    assert_eq!(idx_done.state, "completed");
    assert!(idx_done.processed >= 2);
    let _verify = rt.indexing_verify().await.expect("verify");

    let n1 = rt
        .graph_create_node(GraphCreateNodeRequest {
            kind: "note".to_owned(),
            label: "Beta".to_owned(),
            target_ref: None,
        })
        .await
        .expect("n1");
    let n2 = rt
        .graph_create_node(GraphCreateNodeRequest {
            kind: "document".to_owned(),
            label: "Gamma".to_owned(),
            target_ref: None,
        })
        .await
        .expect("n2");
    let manual_edge = rt
        .graph_add_manual_edge(GraphAddManualEdgeRequest {
            source_id: n1.id.clone(),
            target_id: n2.id.clone(),
            kind: "user_defined".to_owned(),
        })
        .await
        .expect("manual edge");
    assert_eq!(manual_edge.provenance, "manual");

    let recompute = rt.graph_recompute_auto_links().await.expect("recompute");
    assert!(recompute.manual_edges_preserved >= 1);

    let saved = rt
        .graph_save_layout(GraphSaveLayoutRequest {
            positions: vec![NodeLayoutPositionDto {
                node_id: n1.id.clone(),
                x: 42.5,
                y: 88.0,
                pinned: true,
            }],
        })
        .await
        .expect("save layout");
    assert_eq!(saved.saved_count, 1);

    let snap = rt
        .graph_get_snapshot(GraphSnapshotRequest {
            query: None,
            node_kinds: None,
            max_nodes: Some(50),
        })
        .await
        .expect("graph snap");
    let pinned_n1 = snap
        .nodes
        .iter()
        .find(|n| n.id == n1.id)
        .expect("n1 in snap");
    assert!(pinned_n1.pinned);
    assert!((pinned_n1.x - 42.5).abs() < 1e-6);

    let _computed = rt
        .graph_compute_layout(GraphComputeLayoutRequest {
            width: Some(800.0),
            height: Some(600.0),
            iterations: Some(15),
        })
        .await
        .expect("compute layout");

    // Collections & Tags
    let col = rt
        .collections_create(CollectionsCreateRequest {
            name: "Research".to_owned(),
            description: Some("Core docs".to_owned()),
        })
        .await
        .expect("col");
    let tag = rt
        .tags_create(TagsCreateRequest {
            name: "rust".to_owned(),
            color: Some("#f97316".to_owned()),
        })
        .await
        .expect("tag");
    rt.collections_add_item(CollectionAddItemRequest {
        collection_id: col.id.clone(),
        item_id: n1.id.clone(),
        item_kind: "note".to_owned(),
    })
    .await
    .expect("add item");
    let items = rt
        .collections_list_items(CollectionItemsRequest {
            collection_id: col.id.clone(),
        })
        .await
        .expect("list items");
    assert_eq!(items.len(), 1);
    rt.collections_remove_item(CollectionRemoveItemRequest {
        collection_id: col.id.clone(),
        item_id: n1.id.clone(),
    })
    .await
    .expect("remove item");
    let cl = rt.collections_list().await.expect("collections list");
    assert_eq!(cl.collections.len(), 1);
    assert_eq!(cl.tags.len(), 1);

    // Delete graph edge/node require consent
    assert_eq!(
        rt.graph_delete_edge(GraphDeleteEdgeRequest {
            edge_id: manual_edge.id.clone(),
            confirmed: false,
        })
        .await
        .unwrap_err()
        .code,
        "consent_required"
    );
    assert_eq!(
        rt.graph_delete_node(GraphDeleteNodeRequest {
            node_id: n2.id.clone(),
            confirmed: false,
        })
        .await
        .unwrap_err()
        .code,
        "consent_required"
    );
    rt.tags_delete(ConfirmIdDeleteRequest {
        id: tag.id,
        confirmed: true,
    })
    .await
    .expect("delete tag");

    // 7. Soundboard: import MP3, play/pause/seek/volume/mode/shortcut/backup/restore/delete
    let mp3_path = workspace.join("custom.mp3");
    tokio::fs::write(&mp3_path, minimal_silent_mp3_bytes())
        .await
        .expect("write mp3");
    let imported_sound = rt
        .soundboard_import_mp3(SoundboardImportRequest {
            source_path: mp3_path.display().to_string(),
            name: Some("Beep".to_owned()),
            category: Some("FX".to_owned()),
            import_mode: "copy_to_library".to_owned(),
            shortcut: Some("Ctrl+1".to_owned()),
        })
        .await
        .expect("import mp3");
    let updated_sound = rt
        .soundboard_update(SoundboardUpdateRequest {
            id: imported_sound.id.clone(),
            name: Some("Beep Pro".to_owned()),
            category: Some("SFX".to_owned()),
            volume: Some(0.8),
            loop_enabled: Some(true),
            shortcut: Some("Ctrl+2".to_owned()),
        })
        .await
        .expect("update sound");
    assert_eq!(updated_sound.name, "Beep Pro");

    let play_st = rt
        .soundboard_play(SoundIdRequest {
            id: imported_sound.id.clone(),
        })
        .await
        .expect("play");
    assert_eq!(play_st.active_tracks.len(), 1);
    let _ = rt
        .soundboard_pause(SoundIdRequest {
            id: imported_sound.id.clone(),
        })
        .await
        .expect("pause");
    let _ = rt
        .soundboard_seek(SoundboardSeekRequest {
            id: imported_sound.id.clone(),
            position_ms: 10,
        })
        .await
        .expect("seek");
    let _ = rt
        .soundboard_set_volume(SoundboardVolumeRequest {
            id: imported_sound.id.clone(),
            volume: 0.5,
        })
        .await
        .expect("vol");
    let excl = rt
        .soundboard_set_mode(SoundboardModeRequest {
            mode: "exclusive".to_owned(),
        })
        .await
        .expect("exclusive");
    assert_eq!(excl.mode, "exclusive");
    let _ = rt.soundboard_stop_all().await.expect("stop all");
    let trig = rt
        .soundboard_trigger_shortcut(SoundboardShortcutRequest {
            shortcut: "Ctrl+2".to_owned(),
        })
        .await
        .expect("shortcut");
    assert_eq!(trig.active_tracks.len(), 1);

    let sb_manifest = data_dir.join("backups").join("soundboard.json");
    let sb_bak = rt
        .soundboard_backup(SoundboardBackupRequest {
            destination_path: sb_manifest.display().to_string(),
        })
        .await
        .expect("sb backup");
    assert!(sb_bak.exported_count >= 3);
    let _sb_rest = rt
        .soundboard_restore(SoundboardRestoreRequest {
            manifest_path: sb_manifest.display().to_string(),
            overwrite_existing: false,
        })
        .await
        .expect("sb restore");
    let sb_list = rt.soundboard_list().await.expect("sb list");
    assert!(sb_list.sounds.len() >= 3);

    assert_eq!(
        rt.soundboard_delete(SoundboardDeleteRequest {
            id: imported_sound.id.clone(),
            delete_copied_file: Some(true),
            confirmed: false,
        })
        .await
        .unwrap_err()
        .code,
        "consent_required"
    );
    rt.soundboard_delete(SoundboardDeleteRequest {
        id: imported_sound.id,
        delete_copied_file: Some(true),
        confirmed: true,
    })
    .await
    .expect("sb delete");

    // 8. Vocabulary: decks, all 4 import paths, 5 study modes, SRS, stats, offline TTS, CSV/JSON backup
    let deck1 = rt
        .vocab_create_deck(VocabCreateDeckRequest {
            name: "TOEIC".to_owned(),
            description: Some("Core words".to_owned()),
        })
        .await
        .expect("deck1");
    let deck1 = rt
        .vocab_rename_deck(VocabRenameDeckRequest {
            deck_id: deck1.id.clone(),
            new_name: "TOEIC Essential".to_owned(),
            new_description: Some("Updated".to_owned()),
        })
        .await
        .expect("rename deck");
    let word1 = rt
        .vocab_add_word(VocabUpsertWordRequest {
            id: None,
            deck_id: deck1.id.clone(),
            word: "resilient".to_owned(),
            meaning: "회복력 있는".to_owned(),
            pronunciation: Some("/rɪˈzɪljənt/".to_owned()),
            example: Some("Atlas is resilient.".to_owned()),
            part_of_speech: Some("adjective".to_owned()),
            memo: None,
            difficulty: Some("medium".to_owned()),
        })
        .await
        .expect("add word");
    let bulk = rt
        .vocab_import_bulk(VocabImportBulkRequest {
            deck_id: deck1.id.clone(),
            raw_lines: "ephemeral, 일시적인\nubiquitous - 어디에나 있는\nresilient, 중복"
                .to_owned(),
        })
        .await
        .expect("bulk");
    assert_eq!(bulk.imported_count, 2);
    assert_eq!(bulk.duplicate_words.len(), 1);

    let deck2 = rt
        .vocab_create_deck(VocabCreateDeckRequest {
            name: "Review Deck".to_owned(),
            description: None,
        })
        .await
        .expect("deck2");
    let from_deck = rt
        .vocab_import_from_deck(VocabImportFromDeckRequest {
            source_deck_id: deck1.id.clone(),
            target_deck_id: deck2.id.clone(),
        })
        .await
        .expect("import from deck");
    assert_eq!(from_deck.imported_count, 3);

    let csv_path = workspace.join("vocab.csv");
    let csv_exp = rt
        .vocab_export_csv(VocabCsvPathRequest {
            deck_id: deck1.id.clone(),
            csv_path: csv_path.display().to_string(),
        })
        .await
        .expect("export csv");
    assert_eq!(csv_exp.exported_count, 3);
    let csv_imp = rt
        .vocab_import_csv(VocabCsvPathRequest {
            deck_id: deck2.id.clone(),
            csv_path: csv_path.display().to_string(),
        })
        .await
        .expect("import csv");
    assert_eq!(csv_imp.duplicate_words.len(), 3);

    // Search unified across files & vocabulary
    let rebuild = rt.search_rebuild_index().await.expect("rebuild");
    assert!(rebuild.indexed_documents >= 5);
    let vocab_search = rt
        .search_query(SearchQueryRequest {
            query: "회복력".to_owned(),
            targets: Some(vec!["vocabulary".to_owned()]),
            ..SearchQueryRequest::default()
        })
        .await
        .expect("vocab search");
    assert!(vocab_search.total_hits >= 1);

    // Quiz + Flashcard + Wrong Answer + SRS + Daily stats + Offline Pronunciation
    let quiz = rt
        .vocab_build_quiz(VocabBuildQuizRequest {
            deck_id: deck1.id.clone(),
            mode: "multiple_choice".to_owned(),
            count: 3,
        })
        .await
        .expect("quiz");
    assert_eq!(quiz.len(), 3);
    let submit = rt
        .vocab_submit_answer(VocabSubmitAnswerRequest {
            vocabulary_id: word1.id.clone(),
            mode: "flashcard".to_owned(),
            user_answer: None,
            memorized: Some(true),
        })
        .await
        .expect("flashcard submit");
    assert!(submit.is_correct);
    assert_eq!(submit.schedule.streak, 1);

    let stats = rt
        .vocab_daily_stats(VocabDailyStatsRequest::default())
        .await
        .expect("daily stats");
    assert_eq!(stats.words_studied, 1);
    assert_eq!(stats.consecutive_days, 1);

    let pron = rt
        .vocab_pronounce_offline(VocabPronounceRequest {
            word: "resilient".to_owned(),
        })
        .await
        .expect("pronounce");
    assert!(pron.spoken);
    assert_eq!(pron.source, "offline_platform_tts");

    let vocab_bak_path = data_dir.join("backups").join("vocab_backup.json");
    let vbak = rt
        .vocab_backup(VocabBackupRequest {
            destination_path: vocab_bak_path.display().to_string(),
        })
        .await
        .expect("vocab backup");
    assert_eq!(vbak.decks_exported, 2);
    let vrest = rt
        .vocab_restore(VocabRestoreRequest {
            backup_path: vocab_bak_path.display().to_string(),
            overwrite_decks: false,
        })
        .await
        .expect("vocab restore");
    assert_eq!(vrest.decks_skipped, 2);

    assert_eq!(
        rt.vocab_delete_deck(VocabDeleteDeckRequest {
            deck_id: deck2.id.clone(),
            confirmed: false,
        })
        .await
        .unwrap_err()
        .code,
        "consent_required"
    );
    let words_list = rt
        .vocab_list_words(VocabListWordsRequest {
            deck_id: Some(deck1.id.clone()),
            query: Some("resilient".to_owned()),
        })
        .await
        .expect("list words");
    assert_eq!(words_list.len(), 1);
    assert_eq!(words_list[0].streak, 1);

    // 9. Settings + DB Backup/Restore + ExtensionHost security policy
    let settings = rt
        .settings_update(SettingsUpdateRequest {
            theme: Some("dark".to_owned()),
            layout_mode: Some("desktop_explorer".to_owned()),
            max_concurrency: Some(2),
            max_file_size_mb: Some(50),
            indexed_roots: None,
        })
        .await
        .expect("settings update");
    assert_eq!(settings.theme, "dark");
    assert_eq!(settings.layout_mode, "desktop_explorer");
    assert!(settings.db_health.integrity_ok);

    let integrity = rt.settings_db_integrity().await.expect("integrity");
    assert!(integrity.integrity_ok);

    let db_bak = data_dir.join("backups").join("atlas_backup.db");
    let bak_res = rt
        .settings_db_backup(DbBackupRequest {
            destination_path: db_bak.display().to_string(),
        })
        .await
        .expect("db backup");
    assert!(bak_res.backed_up);
    let mutated = rt
        .settings_update(SettingsUpdateRequest {
            theme: Some("light".to_owned()),
            ..SettingsUpdateRequest::default()
        })
        .await
        .expect("mutate theme before restore");
    assert_eq!(mutated.theme, "light");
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
    let rest_res = rt
        .settings_db_restore(DbRestoreRequest {
            backup_path: db_bak.display().to_string(),
            confirmed: true,
        })
        .await
        .expect("db restore");
    assert!(rest_res.restored && rest_res.integrity_ok);
    assert_eq!(
        rt.settings_get().await.expect("reloaded settings").theme,
        "dark"
    );

    // ExtensionHost policy enforcement
    let mut perms = BTreeSet::new();
    perms.insert(ExtensionPermission::ReadFileMetadata);
    let valid_ext = ExtensionManifest {
        id: ExtensionId::new(),
        name: "safe-preview".to_owned(),
        version: "0.1.0".to_owned(),
        required_api_version: HOST_EXTENSION_API_VERSION,
        kind: ExtensionKind::FilePreview,
        requested_permissions: perms.clone(),
        granted_permissions: perms,
        security_verified: true,
        license: "MIT".to_owned(),
    };
    rt.extension_host()
        .register_manifest(valid_ext)
        .await
        .expect("register verified ext");
    let final_settings = rt.settings_get().await.expect("settings");
    assert_eq!(final_settings.extensions.len(), 1);
    assert!(final_settings.extensions[0].enabled);
    assert_eq!(final_settings.extensions[0].name, "safe-preview");

    rt.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn android_platform_strictly_disables_dual_panel() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = AppConfig::for_data_dir(dir.path().join("data"));
    cfg.platform = PlatformKind::Android;
    cfg.ui_mode = UiLayoutMode::MobileSinglePanel;

    let rt = AtlasRuntime::bootstrap(cfg, dir.path().join("scoped"))
        .await
        .expect("android bootstrap");

    let info = rt.get_app_info().await.expect("info");
    assert_eq!(info.platform, "android");
    assert_eq!(info.layout_mode, "mobile_single_panel");
    assert!(!info.dual_panel_supported);

    let dp = rt.dual_panel_get_state().await.expect("dp state");
    assert!(!dp.supported);
    assert!(dp.left_tabs.is_empty());

    let err = rt
        .dual_panel_open_tab(DualPanelPathRequest {
            side: "left".to_owned(),
            path: dir.path().join("scoped").display().to_string(),
        })
        .await
        .expect_err("dual panel must reject on Android");
    assert_eq!(err.code, "config");

    let layout_err = rt
        .settings_update(SettingsUpdateRequest {
            layout_mode: Some("desktop_dual_panel".to_owned()),
            ..SettingsUpdateRequest::default()
        })
        .await
        .expect_err("android must reject desktop_dual_panel");
    assert_eq!(layout_err.code, "validation");

    rt.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn ipc_file_paths_and_persisted_index_roots_enforce_root_confinement() {
    use atlas_storage::{MetadataStore, UserSettingRecord};

    let outer = tempfile::tempdir().expect("outer");
    let data_dir = outer.path().join("data");
    let workspace = outer.path().join("workspace");
    let outside_dir = outer.path().join("outside");
    tokio::fs::create_dir_all(&outside_dir)
        .await
        .expect("outside dir");

    let outside_mp3 = outside_dir.join("evil.mp3");
    tokio::fs::write(&outside_mp3, minimal_silent_mp3_bytes())
        .await
        .expect("write outside mp3");
    let outside_file = outside_dir.join("escape.json");
    let outside_csv = outside_dir.join("escape.csv");
    let outside_db = outside_dir.join("escape.db");

    let mut cfg = AppConfig::for_data_dir(&data_dir);
    cfg.platform = PlatformKind::Linux;
    let rt = AtlasRuntime::bootstrap(cfg.clone(), workspace.clone())
        .await
        .expect("bootstrap");

    let deck = rt
        .vocab_create_deck(VocabCreateDeckRequest {
            name: "Security".to_owned(),
            description: None,
        })
        .await
        .expect("deck");

    let traversal = workspace
        .join("..")
        .join("outside")
        .join("escape.json")
        .display()
        .to_string();

    // All 9 media/vocab/settings file-path IPC commands MUST reject outside-root, traversal, and empty paths.
    for bad in [
        outside_mp3.display().to_string(),
        traversal.clone(),
        "   ".to_owned(),
    ] {
        assert_eq!(
            rt.soundboard_import_mp3(SoundboardImportRequest {
                source_path: bad,
                name: Some("Bad".to_owned()),
                category: None,
                import_mode: "copy_to_library".to_owned(),
                shortcut: None,
            })
            .await
            .expect_err("outside mp3 must fail")
            .code,
            "path_violation"
        );
    }

    for bad in [
        outside_file.display().to_string(),
        traversal.clone(),
        String::new(),
    ] {
        assert_eq!(
            rt.soundboard_backup(SoundboardBackupRequest {
                destination_path: bad.clone(),
            })
            .await
            .expect_err("outside soundboard backup must fail")
            .code,
            "path_violation"
        );
        assert_eq!(
            rt.soundboard_restore(SoundboardRestoreRequest {
                manifest_path: bad.clone(),
                overwrite_existing: false,
            })
            .await
            .expect_err("outside soundboard restore must fail")
            .code,
            "path_violation"
        );
        assert_eq!(
            rt.vocab_backup(VocabBackupRequest {
                destination_path: bad.clone(),
            })
            .await
            .expect_err("outside vocab backup must fail")
            .code,
            "path_violation"
        );
        assert_eq!(
            rt.vocab_restore(VocabRestoreRequest {
                backup_path: bad,
                overwrite_decks: false,
            })
            .await
            .expect_err("outside vocab restore must fail")
            .code,
            "path_violation"
        );
    }

    for bad in [
        outside_csv.display().to_string(),
        traversal.clone(),
        String::new(),
    ] {
        assert_eq!(
            rt.vocab_import_csv(VocabCsvPathRequest {
                deck_id: deck.id.clone(),
                csv_path: bad.clone(),
            })
            .await
            .expect_err("outside csv import must fail")
            .code,
            "path_violation"
        );
        assert_eq!(
            rt.vocab_export_csv(VocabCsvPathRequest {
                deck_id: deck.id.clone(),
                csv_path: bad,
            })
            .await
            .expect_err("outside csv export must fail")
            .code,
            "path_violation"
        );
    }

    for bad in [outside_db.display().to_string(), traversal, String::new()] {
        assert_eq!(
            rt.settings_db_backup(DbBackupRequest {
                destination_path: bad.clone(),
            })
            .await
            .expect_err("outside db backup must fail")
            .code,
            "path_violation"
        );
        assert_eq!(
            rt.settings_db_restore(DbRestoreRequest {
                backup_path: bad,
                confirmed: true,
            })
            .await
            .expect_err("outside db restore must fail")
            .code,
            "path_violation"
        );
    }

    // Write commands MUST NOT overwrite the live SQLite DB or its -wal/-shm sidecars.
    let live_db = cfg.database_path.display().to_string();
    let live_wal = format!("{live_db}-wal");
    let live_shm = format!("{live_db}-shm");
    for target in [&live_db, &live_wal, &live_shm] {
        assert_eq!(
            rt.soundboard_backup(SoundboardBackupRequest {
                destination_path: (*target).clone(),
            })
            .await
            .expect_err("writing over live DB must fail")
            .code,
            "path_violation"
        );
        assert_eq!(
            rt.vocab_backup(VocabBackupRequest {
                destination_path: (*target).clone(),
            })
            .await
            .expect_err("writing over live DB must fail")
            .code,
            "path_violation"
        );
        assert_eq!(
            rt.vocab_export_csv(VocabCsvPathRequest {
                deck_id: deck.id.clone(),
                csv_path: (*target).clone(),
            })
            .await
            .expect_err("writing over live DB must fail")
            .code,
            "path_violation"
        );
        assert_eq!(
            rt.settings_db_backup(DbBackupRequest {
                destination_path: (*target).clone(),
            })
            .await
            .expect_err("backing up over live DB must fail")
            .code,
            "path_violation"
        );
        assert_eq!(
            rt.settings_db_restore(DbRestoreRequest {
                backup_path: (*target).clone(),
                confirmed: true,
            })
            .await
            .expect_err("restoring from live DB must fail")
            .code,
            "path_violation"
        );
    }

    // Poisoned `atlas.indexer.roots` persisted in SQLite MUST be sanitized on reload/restore
    // and rejected if explicitly passed to `indexing_start`.
    assert_eq!(
        rt.indexing_start(IndexingStartRequest {
            roots: Some(vec![outside_dir.display().to_string()]),
        })
        .await
        .expect_err("outside indexing root must fail")
        .code,
        "path_violation"
    );

    let poisoned_json = serde_json::to_string(&vec![outside_dir.clone()]).expect("json");
    rt.storage()
        .set_setting(&UserSettingRecord {
            key: "atlas.indexer.roots".to_owned(),
            value_json: poisoned_json,
            updated_at: chrono::Utc::now(),
        })
        .await
        .expect("write poisoned setting");

    let poisoned_bak = data_dir.join("backups").join("poisoned.db");
    rt.settings_db_backup(DbBackupRequest {
        destination_path: poisoned_bak.display().to_string(),
    })
    .await
    .expect("backup poisoned db");
    rt.settings_db_restore(DbRestoreRequest {
        backup_path: poisoned_bak.display().to_string(),
        confirmed: true,
    })
    .await
    .expect("restore poisoned db");

    let sanitized_settings = rt.settings_get().await.expect("settings after restore");
    assert_eq!(
        sanitized_settings.indexed_roots,
        vec![rt.root_dir().display().to_string()]
    );
    let idx_status = rt
        .indexing_start(IndexingStartRequest { roots: None })
        .await
        .expect("indexing_start falls back safely to workspace root");
    assert_eq!(idx_status.roots, vec![rt.root_dir().display().to_string()]);

    rt.shutdown().await.expect("shutdown");
}
