import { invoke } from "@tauri-apps/api/core";
import type { PlatformKind } from "../utils/platform";
import { createLocalPreviewAdapter } from "./mockAdapter";
import type {
  AppInfoDto,
  AtlasErrorPayload,
  CollectionDto,
  CollectionItemDto,
  CollectionsListDto,
  DailyLearningStatsDto,
  DbIntegrityCheckDto,
  DeleteFileResultDto,
  DirectoryListingDto,
  DualPanelStateDto,
  DuplicateGroupDto,
  FavoriteItemDto,
  FileItemDto,
  FilePreviewDto,
  FilePropertiesDto,
  GraphEdgeDto,
  GraphNodeDto,
  GraphSnapshotDto,
  HomeSummaryDto,
  IndexingProgressDto,
  IndexingVerifyDto,
  PlaybackStateDto,
  PronounceResultDto,
  QuizQuestionDto,
  RecomputeAutoLinksDto,
  SearchRebuildDto,
  SearchResponseDto,
  SettingsDto,
  SoundboardBackupDto,
  SoundboardListDto,
  SoundboardRestoreDto,
  SoundItemDto,
  SubmitAnswerResultDto,
  TagDto,
  ToggleFavoriteResultDto,
  TransferResultDto,
  VocabBackupDto,
  VocabRestoreDto,
  VocabularyDeckDto,
  VocabularyImportReportDto,
  VocabularyWordWithStatusDto,
} from "./types";

export type CommandTransport = <T>(
  command: string,
  args?: { req?: Record<string, unknown> },
) => Promise<T>;

export class AtlasApiError extends Error {
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.name = "AtlasApiError";
    this.code = code;
  }
}

export function isTauriRuntime(): boolean {
  return (
    typeof window !== "undefined" &&
    "__TAURI_INTERNALS__" in (window as unknown as Record<string, unknown>)
  );
}

function normalizeError(err: unknown): AtlasApiError {
  if (err instanceof AtlasApiError) {
    return err;
  }
  if (typeof err === "object" && err !== null && "code" in err && "message" in err) {
    const payload = err as AtlasErrorPayload;
    return new AtlasApiError(String(payload.code), String(payload.message));
  }
  if (err instanceof Error) {
    return new AtlasApiError("internal", err.message);
  }
  return new AtlasApiError("internal", String(err));
}

export class AtlasClient {
  private readonly transport: CommandTransport;

  constructor(transport?: CommandTransport) {
    if (transport) {
      this.transport = transport;
    } else if (isTauriRuntime()) {
      this.transport = <T>(cmd: string, args?: { req?: Record<string, unknown> }) =>
        args ? invoke<T>(cmd, args) : invoke<T>(cmd);
    } else {
      this.transport = createLocalPreviewAdapter();
    }
  }

  static forLocalPreview(platform: PlatformKind = "windows"): AtlasClient {
    return new AtlasClient(createLocalPreviewAdapter(platform));
  }

  private async call<T>(command: string, req?: Record<string, unknown>): Promise<T> {
    try {
      return req === undefined
        ? await this.transport<T>(command)
        : await this.transport<T>(command, { req });
    } catch (err) {
      throw normalizeError(err);
    }
  }

  // 1. Home & System
  getAppInfo(): Promise<AppInfoDto> {
    return this.call("get_app_info");
  }

  getHomeSummary(): Promise<HomeSummaryDto> {
    return this.call("get_home_summary");
  }

  // 2. Files
  filesListDir(req: {
    path: string;
    sort_by?: "name" | "size" | "modified_at" | "extension";
    descending?: boolean;
    filter_query?: string;
    include_hidden?: boolean;
  }): Promise<DirectoryListingDto> {
    return this.call("files_list_dir", req);
  }

  filesPreview(path: string): Promise<FilePreviewDto> {
    return this.call("files_preview", { path });
  }

  filesProperties(path: string, compute_hash = false): Promise<FilePropertiesDto> {
    return this.call("files_properties", { path, compute_hash });
  }

  filesCreateDir(parent_path: string, name: string): Promise<FileItemDto> {
    return this.call("files_create_dir", { parent_path, name });
  }

  filesCreateFile(parent_path: string, name: string, content = ""): Promise<FileItemDto> {
    return this.call("files_create_file", { parent_path, name, content });
  }

  filesRename(path: string, new_name: string): Promise<FileItemDto> {
    return this.call("files_rename", { path, new_name });
  }

  filesCopy(
    source_path: string,
    target_dir: string,
    conflict_policy: "rename" | "overwrite" | "skip" = "rename",
  ): Promise<TransferResultDto> {
    return this.call("files_copy", { source_path, target_dir, conflict_policy });
  }

  filesMove(
    source_path: string,
    target_dir: string,
    conflict_policy: "rename" | "overwrite" | "skip" = "rename",
  ): Promise<TransferResultDto> {
    return this.call("files_move", { source_path, target_dir, conflict_policy });
  }

  filesDelete(path: string, to_trash: boolean, confirmed: boolean): Promise<DeleteFileResultDto> {
    return this.call("files_delete", { path, to_trash, confirmed });
  }

  filesListFavorites(): Promise<FavoriteItemDto[]> {
    return this.call("files_list_favorites");
  }

  filesToggleFavorite(path: string, label?: string): Promise<ToggleFavoriteResultDto> {
    return this.call("files_toggle_favorite", { path, label });
  }

  filesFindDuplicates(root_path: string): Promise<DuplicateGroupDto[]> {
    return this.call("files_find_duplicates", { root_path });
  }

  // 3. Dual Panel (Desktop only)
  dualPanelGetState(): Promise<DualPanelStateDto> {
    return this.call("dual_panel_get_state");
  }

  dualPanelOpenTab(side: "left" | "right", path: string): Promise<DualPanelStateDto> {
    return this.call("dual_panel_open_tab", { side, path });
  }

  dualPanelCloseTab(side: "left" | "right", index: number): Promise<DualPanelStateDto> {
    return this.call("dual_panel_close_tab", { side, index });
  }

  dualPanelNavigate(side: "left" | "right", path: string): Promise<DualPanelStateDto> {
    return this.call("dual_panel_navigate", { side, path });
  }

  dualPanelSetActive(side: "left" | "right", tab_index?: number): Promise<DualPanelStateDto> {
    return this.call("dual_panel_set_active", { side, tab_index });
  }

  dualPanelTransfer(req: {
    source_path: string;
    source_side: "left" | "right";
    operation: "copy" | "move";
    conflict_policy?: "rename" | "overwrite" | "skip";
  }): Promise<TransferResultDto> {
    return this.call("dual_panel_transfer", req);
  }

  // 4. Knowledge Graph
  graphGetSnapshot(req?: {
    query?: string;
    node_kinds?: string[];
    max_nodes?: number;
  }): Promise<GraphSnapshotDto> {
    return this.call("graph_get_snapshot", req ?? {});
  }

  graphCreateNode(kind: string, label: string, target_ref?: string): Promise<GraphNodeDto> {
    return this.call("graph_create_node", { kind, label, target_ref });
  }

  graphDeleteNode(node_id: string, confirmed: boolean): Promise<{ deleted: boolean }> {
    return this.call("graph_delete_node", { node_id, confirmed });
  }

  graphAddManualEdge(source_id: string, target_id: string, kind: string): Promise<GraphEdgeDto> {
    return this.call("graph_add_manual_edge", { source_id, target_id, kind });
  }

  graphDeleteEdge(edge_id: string, confirmed: boolean): Promise<{ deleted: boolean }> {
    return this.call("graph_delete_edge", { edge_id, confirmed });
  }

  graphRecomputeAutoLinks(): Promise<RecomputeAutoLinksDto> {
    return this.call("graph_recompute_auto_links");
  }

  graphSaveLayout(
    positions: Array<{ node_id: string; x: number; y: number; pinned: boolean }>,
  ): Promise<{ saved_count: number }> {
    return this.call("graph_save_layout", { positions });
  }

  graphComputeLayout(req?: {
    width?: number;
    height?: number;
    iterations?: number;
  }): Promise<GraphSnapshotDto> {
    return this.call("graph_compute_layout", req ?? {});
  }

  // 5. Search
  searchQuery(req: {
    query: string;
    targets?: string[];
    extensions?: string[];
    min_size?: number;
    max_size?: number;
    sort_by?:
      | "relevance"
      | "modified_desc"
      | "modified_asc"
      | "size_desc"
      | "size_asc"
      | "name_asc";
    limit?: number;
    offset?: number;
  }): Promise<SearchResponseDto> {
    return this.call("search_query", req);
  }

  searchRebuildIndex(): Promise<SearchRebuildDto> {
    return this.call("search_rebuild_index");
  }

  // 6. Collections & Tags
  collectionsList(): Promise<CollectionsListDto> {
    return this.call("collections_list");
  }

  collectionsCreate(name: string, description?: string): Promise<CollectionDto> {
    return this.call("collections_create", { name, description });
  }

  collectionsDelete(id: string, confirmed: boolean): Promise<{ deleted: boolean }> {
    return this.call("collections_delete", { id, confirmed });
  }

  collectionsListItems(collection_id: string): Promise<CollectionItemDto[]> {
    return this.call("collections_list_items", { collection_id });
  }

  collectionsAddItem(
    collection_id: string,
    item_id: string,
    item_kind: string,
  ): Promise<{ added: boolean }> {
    return this.call("collections_add_item", { collection_id, item_id, item_kind });
  }

  collectionsRemoveItem(collection_id: string, item_id: string): Promise<{ removed: boolean }> {
    return this.call("collections_remove_item", { collection_id, item_id });
  }

  tagsCreate(name: string, color?: string): Promise<TagDto> {
    return this.call("tags_create", { name, color });
  }

  tagsDelete(id: string, confirmed: boolean): Promise<{ deleted: boolean }> {
    return this.call("tags_delete", { id, confirmed });
  }

  // 7. Soundboard
  soundboardList(): Promise<SoundboardListDto> {
    return this.call("soundboard_list");
  }

  soundboardImportMp3(req: {
    source_path: string;
    name?: string;
    category?: string;
    import_mode: "reference_original" | "copy_to_library";
    shortcut?: string;
  }): Promise<SoundItemDto> {
    return this.call("soundboard_import_mp3", req);
  }

  soundboardUpdate(req: {
    id: string;
    name?: string;
    category?: string;
    volume?: number;
    loop_enabled?: boolean;
    shortcut?: string;
  }): Promise<SoundItemDto> {
    return this.call("soundboard_update", req);
  }

  soundboardDelete(
    id: string,
    confirmed: boolean,
    delete_copied_file = true,
  ): Promise<{ deleted: boolean }> {
    return this.call("soundboard_delete", { id, delete_copied_file, confirmed });
  }

  soundboardPlay(id: string): Promise<PlaybackStateDto> {
    return this.call("soundboard_play", { id });
  }

  soundboardPause(id: string): Promise<PlaybackStateDto> {
    return this.call("soundboard_pause", { id });
  }

  soundboardStop(id: string): Promise<PlaybackStateDto> {
    return this.call("soundboard_stop", { id });
  }

  soundboardStopAll(): Promise<PlaybackStateDto> {
    return this.call("soundboard_stop_all");
  }

  soundboardSeek(id: string, position_ms: number): Promise<PlaybackStateDto> {
    return this.call("soundboard_seek", { id, position_ms });
  }

  soundboardSetVolume(id: string, volume: number): Promise<PlaybackStateDto> {
    return this.call("soundboard_set_volume", { id, volume });
  }

  soundboardSetMode(mode: "concurrent" | "exclusive"): Promise<PlaybackStateDto> {
    return this.call("soundboard_set_mode", { mode });
  }

  soundboardTriggerShortcut(shortcut: string): Promise<PlaybackStateDto> {
    return this.call("soundboard_trigger_shortcut", { shortcut });
  }

  soundboardBackup(destination_path: string): Promise<SoundboardBackupDto> {
    return this.call("soundboard_backup", { destination_path });
  }

  soundboardRestore(
    manifest_path: string,
    overwrite_existing: boolean,
  ): Promise<SoundboardRestoreDto> {
    return this.call("soundboard_restore", { manifest_path, overwrite_existing });
  }

  // 8. Vocabulary
  vocabListDecks(): Promise<VocabularyDeckDto[]> {
    return this.call("vocab_list_decks");
  }

  vocabCreateDeck(name: string, description?: string): Promise<VocabularyDeckDto> {
    return this.call("vocab_create_deck", { name, description });
  }

  vocabRenameDeck(
    deck_id: string,
    new_name: string,
    new_description?: string,
  ): Promise<VocabularyDeckDto> {
    return this.call("vocab_rename_deck", { deck_id, new_name, new_description });
  }

  vocabDeleteDeck(deck_id: string, confirmed: boolean): Promise<{ deleted: boolean }> {
    return this.call("vocab_delete_deck", { deck_id, confirmed });
  }

  vocabListWords(deck_id?: string, query?: string): Promise<VocabularyWordWithStatusDto[]> {
    return this.call("vocab_list_words", { deck_id, query });
  }

  vocabAddWord(req: {
    deck_id: string;
    word: string;
    meaning: string;
    pronunciation?: string;
    example?: string;
    part_of_speech?: string;
    memo?: string;
    difficulty?: string;
  }): Promise<VocabularyWordWithStatusDto> {
    return this.call("vocab_add_word", req);
  }

  vocabUpdateWord(req: {
    id: string;
    deck_id: string;
    word: string;
    meaning: string;
    pronunciation?: string;
    example?: string;
    part_of_speech?: string;
    memo?: string;
    difficulty?: string;
  }): Promise<VocabularyWordWithStatusDto> {
    return this.call("vocab_update_word", req);
  }

  vocabDeleteWord(id: string, confirmed: boolean): Promise<{ deleted: boolean }> {
    return this.call("vocab_delete_word", { id, confirmed });
  }

  vocabImportBulk(deck_id: string, raw_lines: string): Promise<VocabularyImportReportDto> {
    return this.call("vocab_import_bulk", { deck_id, raw_lines });
  }

  vocabImportCsv(deck_id: string, csv_path: string): Promise<VocabularyImportReportDto> {
    return this.call("vocab_import_csv", { deck_id, csv_path });
  }

  vocabImportFromDeck(
    source_deck_id: string,
    target_deck_id: string,
  ): Promise<VocabularyImportReportDto> {
    return this.call("vocab_import_from_deck", { source_deck_id, target_deck_id });
  }

  vocabExportCsv(
    deck_id: string,
    csv_path: string,
  ): Promise<{ exported_count: number; path: string }> {
    return this.call("vocab_export_csv", { deck_id, csv_path });
  }

  vocabBuildQuiz(deck_id: string, mode: string, count = 10): Promise<QuizQuestionDto[]> {
    return this.call("vocab_build_quiz", { deck_id, mode, count });
  }

  vocabSubmitAnswer(req: {
    vocabulary_id: string;
    mode: string;
    user_answer?: string;
    memorized?: boolean;
  }): Promise<SubmitAnswerResultDto> {
    return this.call("vocab_submit_answer", req);
  }

  vocabDailyStats(date?: string): Promise<DailyLearningStatsDto> {
    return this.call("vocab_daily_stats", { date });
  }

  vocabPronounceOffline(word: string): Promise<PronounceResultDto> {
    return this.call("vocab_pronounce_offline", { word });
  }

  vocabBackup(destination_path: string): Promise<VocabBackupDto> {
    return this.call("vocab_backup", { destination_path });
  }

  vocabRestore(backup_path: string, overwrite_decks: boolean): Promise<VocabRestoreDto> {
    return this.call("vocab_restore", { backup_path, overwrite_decks });
  }

  // 9. Settings
  settingsGet(): Promise<SettingsDto> {
    return this.call("settings_get");
  }

  settingsUpdate(req: {
    theme?: "light" | "dark";
    layout_mode?: "desktop_explorer" | "desktop_dual_panel" | "mobile_single_panel";
    max_concurrency?: number;
    max_file_size_mb?: number;
    indexed_roots?: string[];
  }): Promise<SettingsDto> {
    return this.call("settings_update", req);
  }

  settingsDbIntegrity(): Promise<DbIntegrityCheckDto> {
    return this.call("settings_db_integrity");
  }

  settingsDbBackup(destination_path: string): Promise<{ path: string; backed_up: boolean }> {
    return this.call("settings_db_backup", { destination_path });
  }

  settingsDbRestore(
    backup_path: string,
    confirmed: boolean,
  ): Promise<{ restored: boolean; integrity_ok: boolean }> {
    return this.call("settings_db_restore", { backup_path, confirmed });
  }

  // 10. Indexing Monitor
  indexingGetStatus(): Promise<IndexingProgressDto> {
    return this.call("indexing_get_status");
  }

  indexingStart(roots?: string[]): Promise<IndexingProgressDto> {
    return this.call("indexing_start", { roots });
  }

  indexingPause(): Promise<IndexingProgressDto> {
    return this.call("indexing_pause");
  }

  indexingResume(): Promise<IndexingProgressDto> {
    return this.call("indexing_resume");
  }

  indexingCancel(): Promise<IndexingProgressDto> {
    return this.call("indexing_cancel");
  }

  indexingVerify(): Promise<IndexingVerifyDto> {
    return this.call("indexing_verify");
  }
}

export const atlasClient = new AtlasClient();
