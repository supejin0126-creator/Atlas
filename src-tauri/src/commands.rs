//! Tauri v2 `#[tauri::command]` IPC handlers forwarding directly to [`AtlasRuntime`].
//!
//! All argument structs and responses use `snake_case` JSON matching `ui/src/api/atlasClient.ts`.

use tauri::State;

use atlas_bridge::{
    AddedResponse, ApiResult, AppInfoDto, AtlasRuntime, CollectionAddItemRequest, CollectionDto,
    CollectionItemDto, CollectionItemsRequest, CollectionRemoveItemRequest,
    CollectionsCreateRequest, CollectionsListDto, ConfirmIdDeleteRequest, DailyLearningStatsDto,
    DbBackupRequest, DbBackupResponse, DbIntegrityResponse, DbRestoreRequest, DbRestoreResponse,
    DeletedResponse, DirectoryListingDto, DualPanelCloseTabRequest, DualPanelPathRequest,
    DualPanelSetActiveRequest, DualPanelStateDto, DualPanelTransferRequest, DuplicateGroupDto,
    FavoriteItemDto, FileItemDto, FileOpResultDto, FilePreviewDto, FilePropertiesDto,
    FilesCopyMoveRequest, FilesCreateDirRequest, FilesCreateFileRequest, FilesDeleteRequest,
    FilesDeleteResponse, FilesFindDuplicatesRequest, FilesListDirRequest, FilesPreviewRequest,
    FilesPropertiesRequest, FilesRenameRequest, FilesToggleFavoriteRequest,
    FilesToggleFavoriteResponse, GraphAddManualEdgeRequest, GraphComputeLayoutRequest,
    GraphCreateNodeRequest, GraphDeleteEdgeRequest, GraphDeleteNodeRequest, GraphEdgeDto,
    GraphNodeDto, GraphSaveLayoutRequest, GraphSaveLayoutResponse, GraphSnapshotDto,
    GraphSnapshotRequest, HomeSummaryDto, IndexingProgressDto, IndexingStartRequest,
    IndexingVerifyResponse, PlaybackStateDto, QuizQuestionDto, QuizSubmitResultDto,
    RecomputeAutoLinksResponse, RemovedResponse, SearchQueryRequest, SearchRebuildResponse,
    SearchResponseDto, SettingsDto, SettingsUpdateRequest, SoundIdRequest, SoundItemDto,
    SoundboardBackupRequest, SoundboardBackupResponse, SoundboardDeleteRequest,
    SoundboardImportRequest, SoundboardListDto, SoundboardModeRequest, SoundboardRestoreRequest,
    SoundboardRestoreResponse, SoundboardSeekRequest, SoundboardShortcutRequest,
    SoundboardUpdateRequest, SoundboardVolumeRequest, TagDto, TagsCreateRequest,
    VocabBackupRequest, VocabBackupResponse, VocabBuildQuizRequest, VocabCreateDeckRequest,
    VocabCsvExportResponse, VocabCsvPathRequest, VocabDailyStatsRequest, VocabDeleteDeckRequest,
    VocabImportBulkRequest, VocabImportFromDeckRequest, VocabListWordsRequest,
    VocabPronounceRequest, VocabPronounceResponse, VocabRenameDeckRequest, VocabRestoreRequest,
    VocabRestoreResponse, VocabSubmitAnswerRequest, VocabUpsertWordRequest, VocabularyDeckDto,
    VocabularyImportReportDto, VocabularyWordWithStatusDto,
};

// 1. Home / System
#[tauri::command]
pub async fn get_app_info(state: State<'_, AtlasRuntime>) -> ApiResult<AppInfoDto> {
    state.get_app_info().await
}

#[tauri::command]
pub async fn get_home_summary(state: State<'_, AtlasRuntime>) -> ApiResult<HomeSummaryDto> {
    state.get_home_summary().await
}

// 2. Files
#[tauri::command]
pub async fn files_list_dir(
    state: State<'_, AtlasRuntime>,
    req: FilesListDirRequest,
) -> ApiResult<DirectoryListingDto> {
    state.files_list_dir(req).await
}

#[tauri::command]
pub async fn files_preview(
    state: State<'_, AtlasRuntime>,
    req: FilesPreviewRequest,
) -> ApiResult<FilePreviewDto> {
    state.files_preview(req).await
}

#[tauri::command]
pub async fn files_properties(
    state: State<'_, AtlasRuntime>,
    req: FilesPropertiesRequest,
) -> ApiResult<FilePropertiesDto> {
    state.files_properties(req).await
}

#[tauri::command]
pub async fn files_create_dir(
    state: State<'_, AtlasRuntime>,
    req: FilesCreateDirRequest,
) -> ApiResult<FileItemDto> {
    state.files_create_dir(req).await
}

#[tauri::command]
pub async fn files_create_file(
    state: State<'_, AtlasRuntime>,
    req: FilesCreateFileRequest,
) -> ApiResult<FileItemDto> {
    state.files_create_file(req).await
}

#[tauri::command]
pub async fn files_rename(
    state: State<'_, AtlasRuntime>,
    req: FilesRenameRequest,
) -> ApiResult<FileItemDto> {
    state.files_rename(req).await
}

#[tauri::command]
pub async fn files_copy(
    state: State<'_, AtlasRuntime>,
    req: FilesCopyMoveRequest,
) -> ApiResult<FileOpResultDto> {
    state.files_copy(req).await
}

#[tauri::command]
pub async fn files_move(
    state: State<'_, AtlasRuntime>,
    req: FilesCopyMoveRequest,
) -> ApiResult<FileOpResultDto> {
    state.files_move(req).await
}

#[tauri::command]
pub async fn files_delete(
    state: State<'_, AtlasRuntime>,
    req: FilesDeleteRequest,
) -> ApiResult<FilesDeleteResponse> {
    state.files_delete(req).await
}

#[tauri::command]
pub async fn files_list_favorites(
    state: State<'_, AtlasRuntime>,
) -> ApiResult<Vec<FavoriteItemDto>> {
    state.files_list_favorites().await
}

#[tauri::command]
pub async fn files_toggle_favorite(
    state: State<'_, AtlasRuntime>,
    req: FilesToggleFavoriteRequest,
) -> ApiResult<FilesToggleFavoriteResponse> {
    state.files_toggle_favorite(req).await
}

#[tauri::command]
pub async fn files_find_duplicates(
    state: State<'_, AtlasRuntime>,
    req: FilesFindDuplicatesRequest,
) -> ApiResult<Vec<DuplicateGroupDto>> {
    state.files_find_duplicates(req).await
}

// 3. Dual Panel (Desktop only)
#[tauri::command]
pub async fn dual_panel_get_state(state: State<'_, AtlasRuntime>) -> ApiResult<DualPanelStateDto> {
    state.dual_panel_get_state().await
}

#[tauri::command]
pub async fn dual_panel_open_tab(
    state: State<'_, AtlasRuntime>,
    req: DualPanelPathRequest,
) -> ApiResult<DualPanelStateDto> {
    state.dual_panel_open_tab(req).await
}

#[tauri::command]
pub async fn dual_panel_close_tab(
    state: State<'_, AtlasRuntime>,
    req: DualPanelCloseTabRequest,
) -> ApiResult<DualPanelStateDto> {
    state.dual_panel_close_tab(req).await
}

#[tauri::command]
pub async fn dual_panel_navigate(
    state: State<'_, AtlasRuntime>,
    req: DualPanelPathRequest,
) -> ApiResult<DualPanelStateDto> {
    state.dual_panel_navigate(req).await
}

#[tauri::command]
pub async fn dual_panel_set_active(
    state: State<'_, AtlasRuntime>,
    req: DualPanelSetActiveRequest,
) -> ApiResult<DualPanelStateDto> {
    state.dual_panel_set_active(req).await
}

#[tauri::command]
pub async fn dual_panel_transfer(
    state: State<'_, AtlasRuntime>,
    req: DualPanelTransferRequest,
) -> ApiResult<FileOpResultDto> {
    state.dual_panel_transfer(req).await
}

// 4. Knowledge Graph
#[tauri::command]
pub async fn graph_get_snapshot(
    state: State<'_, AtlasRuntime>,
    req: GraphSnapshotRequest,
) -> ApiResult<GraphSnapshotDto> {
    state.graph_get_snapshot(req).await
}

#[tauri::command]
pub async fn graph_create_node(
    state: State<'_, AtlasRuntime>,
    req: GraphCreateNodeRequest,
) -> ApiResult<GraphNodeDto> {
    state.graph_create_node(req).await
}

#[tauri::command]
pub async fn graph_delete_node(
    state: State<'_, AtlasRuntime>,
    req: GraphDeleteNodeRequest,
) -> ApiResult<DeletedResponse> {
    state.graph_delete_node(req).await
}

#[tauri::command]
pub async fn graph_add_manual_edge(
    state: State<'_, AtlasRuntime>,
    req: GraphAddManualEdgeRequest,
) -> ApiResult<GraphEdgeDto> {
    state.graph_add_manual_edge(req).await
}

#[tauri::command]
pub async fn graph_delete_edge(
    state: State<'_, AtlasRuntime>,
    req: GraphDeleteEdgeRequest,
) -> ApiResult<DeletedResponse> {
    state.graph_delete_edge(req).await
}

#[tauri::command]
pub async fn graph_recompute_auto_links(
    state: State<'_, AtlasRuntime>,
) -> ApiResult<RecomputeAutoLinksResponse> {
    state.graph_recompute_auto_links().await
}

#[tauri::command]
pub async fn graph_save_layout(
    state: State<'_, AtlasRuntime>,
    req: GraphSaveLayoutRequest,
) -> ApiResult<GraphSaveLayoutResponse> {
    state.graph_save_layout(req).await
}

#[tauri::command]
pub async fn graph_compute_layout(
    state: State<'_, AtlasRuntime>,
    req: GraphComputeLayoutRequest,
) -> ApiResult<GraphSnapshotDto> {
    state.graph_compute_layout(req).await
}

// 5. Search
#[tauri::command]
pub async fn search_query(
    state: State<'_, AtlasRuntime>,
    req: SearchQueryRequest,
) -> ApiResult<SearchResponseDto> {
    state.search_query(req).await
}

#[tauri::command]
pub async fn search_rebuild_index(
    state: State<'_, AtlasRuntime>,
) -> ApiResult<SearchRebuildResponse> {
    state.search_rebuild_index().await
}

// 6. Collections & Tags
#[tauri::command]
pub async fn collections_list(state: State<'_, AtlasRuntime>) -> ApiResult<CollectionsListDto> {
    state.collections_list().await
}

#[tauri::command]
pub async fn collections_create(
    state: State<'_, AtlasRuntime>,
    req: CollectionsCreateRequest,
) -> ApiResult<CollectionDto> {
    state.collections_create(req).await
}

#[tauri::command]
pub async fn collections_delete(
    state: State<'_, AtlasRuntime>,
    req: ConfirmIdDeleteRequest,
) -> ApiResult<DeletedResponse> {
    state.collections_delete(req).await
}

#[tauri::command]
pub async fn collections_list_items(
    state: State<'_, AtlasRuntime>,
    req: CollectionItemsRequest,
) -> ApiResult<Vec<CollectionItemDto>> {
    state.collections_list_items(req).await
}

#[tauri::command]
pub async fn collections_add_item(
    state: State<'_, AtlasRuntime>,
    req: CollectionAddItemRequest,
) -> ApiResult<AddedResponse> {
    state.collections_add_item(req).await
}

#[tauri::command]
pub async fn collections_remove_item(
    state: State<'_, AtlasRuntime>,
    req: CollectionRemoveItemRequest,
) -> ApiResult<RemovedResponse> {
    state.collections_remove_item(req).await
}

#[tauri::command]
pub async fn tags_create(
    state: State<'_, AtlasRuntime>,
    req: TagsCreateRequest,
) -> ApiResult<TagDto> {
    state.tags_create(req).await
}

#[tauri::command]
pub async fn tags_delete(
    state: State<'_, AtlasRuntime>,
    req: ConfirmIdDeleteRequest,
) -> ApiResult<DeletedResponse> {
    state.tags_delete(req).await
}

// 7. Soundboard
#[tauri::command]
pub async fn soundboard_list(state: State<'_, AtlasRuntime>) -> ApiResult<SoundboardListDto> {
    state.soundboard_list().await
}

#[tauri::command]
pub async fn soundboard_import_mp3(
    state: State<'_, AtlasRuntime>,
    req: SoundboardImportRequest,
) -> ApiResult<SoundItemDto> {
    state.soundboard_import_mp3(req).await
}

#[tauri::command]
pub async fn soundboard_update(
    state: State<'_, AtlasRuntime>,
    req: SoundboardUpdateRequest,
) -> ApiResult<SoundItemDto> {
    state.soundboard_update(req).await
}

#[tauri::command]
pub async fn soundboard_delete(
    state: State<'_, AtlasRuntime>,
    req: SoundboardDeleteRequest,
) -> ApiResult<DeletedResponse> {
    state.soundboard_delete(req).await
}

#[tauri::command]
pub async fn soundboard_play(
    state: State<'_, AtlasRuntime>,
    req: SoundIdRequest,
) -> ApiResult<PlaybackStateDto> {
    state.soundboard_play(req).await
}

#[tauri::command]
pub async fn soundboard_pause(
    state: State<'_, AtlasRuntime>,
    req: SoundIdRequest,
) -> ApiResult<PlaybackStateDto> {
    state.soundboard_pause(req).await
}

#[tauri::command]
pub async fn soundboard_stop(
    state: State<'_, AtlasRuntime>,
    req: SoundIdRequest,
) -> ApiResult<PlaybackStateDto> {
    state.soundboard_stop(req).await
}

#[tauri::command]
pub async fn soundboard_stop_all(state: State<'_, AtlasRuntime>) -> ApiResult<PlaybackStateDto> {
    state.soundboard_stop_all().await
}

#[tauri::command]
pub async fn soundboard_seek(
    state: State<'_, AtlasRuntime>,
    req: SoundboardSeekRequest,
) -> ApiResult<PlaybackStateDto> {
    state.soundboard_seek(req).await
}

#[tauri::command]
pub async fn soundboard_set_volume(
    state: State<'_, AtlasRuntime>,
    req: SoundboardVolumeRequest,
) -> ApiResult<PlaybackStateDto> {
    state.soundboard_set_volume(req).await
}

#[tauri::command]
pub async fn soundboard_set_mode(
    state: State<'_, AtlasRuntime>,
    req: SoundboardModeRequest,
) -> ApiResult<PlaybackStateDto> {
    state.soundboard_set_mode(req).await
}

#[tauri::command]
pub async fn soundboard_trigger_shortcut(
    state: State<'_, AtlasRuntime>,
    req: SoundboardShortcutRequest,
) -> ApiResult<PlaybackStateDto> {
    state.soundboard_trigger_shortcut(req).await
}

#[tauri::command]
pub async fn soundboard_backup(
    state: State<'_, AtlasRuntime>,
    req: SoundboardBackupRequest,
) -> ApiResult<SoundboardBackupResponse> {
    state.soundboard_backup(req).await
}

#[tauri::command]
pub async fn soundboard_restore(
    state: State<'_, AtlasRuntime>,
    req: SoundboardRestoreRequest,
) -> ApiResult<SoundboardRestoreResponse> {
    state.soundboard_restore(req).await
}

// 8. Vocabulary
#[tauri::command]
pub async fn vocab_list_decks(state: State<'_, AtlasRuntime>) -> ApiResult<Vec<VocabularyDeckDto>> {
    state.vocab_list_decks().await
}

#[tauri::command]
pub async fn vocab_create_deck(
    state: State<'_, AtlasRuntime>,
    req: VocabCreateDeckRequest,
) -> ApiResult<VocabularyDeckDto> {
    state.vocab_create_deck(req).await
}

#[tauri::command]
pub async fn vocab_rename_deck(
    state: State<'_, AtlasRuntime>,
    req: VocabRenameDeckRequest,
) -> ApiResult<VocabularyDeckDto> {
    state.vocab_rename_deck(req).await
}

#[tauri::command]
pub async fn vocab_delete_deck(
    state: State<'_, AtlasRuntime>,
    req: VocabDeleteDeckRequest,
) -> ApiResult<DeletedResponse> {
    state.vocab_delete_deck(req).await
}

#[tauri::command]
pub async fn vocab_list_words(
    state: State<'_, AtlasRuntime>,
    req: VocabListWordsRequest,
) -> ApiResult<Vec<VocabularyWordWithStatusDto>> {
    state.vocab_list_words(req).await
}

#[tauri::command]
pub async fn vocab_add_word(
    state: State<'_, AtlasRuntime>,
    req: VocabUpsertWordRequest,
) -> ApiResult<VocabularyWordWithStatusDto> {
    state.vocab_add_word(req).await
}

#[tauri::command]
pub async fn vocab_update_word(
    state: State<'_, AtlasRuntime>,
    req: VocabUpsertWordRequest,
) -> ApiResult<VocabularyWordWithStatusDto> {
    state.vocab_update_word(req).await
}

#[tauri::command]
pub async fn vocab_delete_word(
    state: State<'_, AtlasRuntime>,
    req: ConfirmIdDeleteRequest,
) -> ApiResult<DeletedResponse> {
    state.vocab_delete_word(req).await
}

#[tauri::command]
pub async fn vocab_import_bulk(
    state: State<'_, AtlasRuntime>,
    req: VocabImportBulkRequest,
) -> ApiResult<VocabularyImportReportDto> {
    state.vocab_import_bulk(req).await
}

#[tauri::command]
pub async fn vocab_import_csv(
    state: State<'_, AtlasRuntime>,
    req: VocabCsvPathRequest,
) -> ApiResult<VocabularyImportReportDto> {
    state.vocab_import_csv(req).await
}

#[tauri::command]
pub async fn vocab_export_csv(
    state: State<'_, AtlasRuntime>,
    req: VocabCsvPathRequest,
) -> ApiResult<VocabCsvExportResponse> {
    state.vocab_export_csv(req).await
}

#[tauri::command]
pub async fn vocab_import_from_deck(
    state: State<'_, AtlasRuntime>,
    req: VocabImportFromDeckRequest,
) -> ApiResult<VocabularyImportReportDto> {
    state.vocab_import_from_deck(req).await
}

#[tauri::command]
pub async fn vocab_build_quiz(
    state: State<'_, AtlasRuntime>,
    req: VocabBuildQuizRequest,
) -> ApiResult<Vec<QuizQuestionDto>> {
    state.vocab_build_quiz(req).await
}

#[tauri::command]
pub async fn vocab_submit_answer(
    state: State<'_, AtlasRuntime>,
    req: VocabSubmitAnswerRequest,
) -> ApiResult<QuizSubmitResultDto> {
    state.vocab_submit_answer(req).await
}

#[tauri::command]
pub async fn vocab_daily_stats(
    state: State<'_, AtlasRuntime>,
    req: VocabDailyStatsRequest,
) -> ApiResult<DailyLearningStatsDto> {
    state.vocab_daily_stats(req).await
}

#[tauri::command]
pub async fn vocab_pronounce_offline(
    state: State<'_, AtlasRuntime>,
    req: VocabPronounceRequest,
) -> ApiResult<VocabPronounceResponse> {
    state.vocab_pronounce_offline(req).await
}

#[tauri::command]
pub async fn vocab_backup(
    state: State<'_, AtlasRuntime>,
    req: VocabBackupRequest,
) -> ApiResult<VocabBackupResponse> {
    state.vocab_backup(req).await
}

#[tauri::command]
pub async fn vocab_restore(
    state: State<'_, AtlasRuntime>,
    req: VocabRestoreRequest,
) -> ApiResult<VocabRestoreResponse> {
    state.vocab_restore(req).await
}

// 9. Settings
#[tauri::command]
pub async fn settings_get(state: State<'_, AtlasRuntime>) -> ApiResult<SettingsDto> {
    state.settings_get().await
}

#[tauri::command]
pub async fn settings_update(
    state: State<'_, AtlasRuntime>,
    req: SettingsUpdateRequest,
) -> ApiResult<SettingsDto> {
    state.settings_update(req).await
}

#[tauri::command]
pub async fn settings_db_integrity(
    state: State<'_, AtlasRuntime>,
) -> ApiResult<DbIntegrityResponse> {
    state.settings_db_integrity().await
}

#[tauri::command]
pub async fn settings_db_backup(
    state: State<'_, AtlasRuntime>,
    req: DbBackupRequest,
) -> ApiResult<DbBackupResponse> {
    state.settings_db_backup(req).await
}

#[tauri::command]
pub async fn settings_db_restore(
    state: State<'_, AtlasRuntime>,
    req: DbRestoreRequest,
) -> ApiResult<DbRestoreResponse> {
    state.settings_db_restore(req).await
}

// 10. Indexing Monitor
#[tauri::command]
pub async fn indexing_get_status(state: State<'_, AtlasRuntime>) -> ApiResult<IndexingProgressDto> {
    state.indexing_get_status().await
}

#[tauri::command]
pub async fn indexing_start(
    state: State<'_, AtlasRuntime>,
    req: IndexingStartRequest,
) -> ApiResult<IndexingProgressDto> {
    state.indexing_start(req).await
}

#[tauri::command]
pub async fn indexing_pause(state: State<'_, AtlasRuntime>) -> ApiResult<IndexingProgressDto> {
    state.indexing_pause().await
}

#[tauri::command]
pub async fn indexing_resume(state: State<'_, AtlasRuntime>) -> ApiResult<IndexingProgressDto> {
    state.indexing_resume().await
}

#[tauri::command]
pub async fn indexing_cancel(state: State<'_, AtlasRuntime>) -> ApiResult<IndexingProgressDto> {
    state.indexing_cancel().await
}

#[tauri::command]
pub async fn indexing_verify(state: State<'_, AtlasRuntime>) -> ApiResult<IndexingVerifyResponse> {
    state.indexing_verify().await
}
