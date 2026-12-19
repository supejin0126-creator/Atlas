import type { PlatformKind, ThemeMode, UiLayoutMode } from "../utils/platform";

export interface AtlasErrorPayload {
  code: string;
  message: string;
}

export interface FutureCapabilityStatusDto {
  implemented: boolean;
  enabled?: boolean;
  provider_name: string | null;
  message: string;
  planned_capabilities: string[];
}

export interface AppInfoDto {
  version: string;
  platform: PlatformKind;
  layout_mode: UiLayoutMode;
  dual_panel_supported: boolean;
  root_dir: string;
  data_dir: string;
  theme: ThemeMode;
  ai_enabled: boolean;
  sync_status: FutureCapabilityStatusDto;
  ai_status: FutureCapabilityStatusDto;
}

export interface ModuleHealthDto {
  id: string;
  name: string;
  health: string;
}

export interface FavoriteItemDto {
  path: string;
  label: string;
  is_dir: boolean;
}

export interface FileItemDto {
  path: string;
  name: string;
  is_dir: boolean;
  size_bytes: number;
  extension: string | null;
  modified_at: string | null;
  is_hidden: boolean;
  is_favorite: boolean;
}

export interface BreadcrumbDto {
  name: string;
  path: string;
}

export interface DirectoryListingDto {
  current_path: string;
  parent_path: string | null;
  breadcrumbs: BreadcrumbDto[];
  entries: FileItemDto[];
  total_count: number;
}

export interface FilePreviewDto {
  path: string;
  name: string;
  kind: "text" | "markdown" | "json" | "csv" | "image" | "audio" | "binary";
  size_bytes: number;
  mime_hint: string;
  text_content: string | null;
  truncated: boolean;
}

export interface FilePropertiesDto {
  path: string;
  name: string;
  is_dir: boolean;
  size_bytes: number;
  extension: string | null;
  modified_at: string | null;
  created_at: string | null;
  readonly: boolean;
  sha256: string | null;
}

export interface TransferResultDto {
  destination_path: string;
  skipped: boolean;
}

export interface DeleteFileResultDto {
  deleted: boolean;
  trashed_id: string | null;
}

export interface ToggleFavoriteResultDto {
  is_favorite: boolean;
  favorites: FavoriteItemDto[];
}

export interface DuplicateGroupDto {
  sha256: string;
  size_bytes: number;
  paths: string[];
}

export interface DualPanelTabDto {
  id: string;
  title: string;
  path: string;
}

export interface DualPanelStateDto {
  supported: boolean;
  active_side: "left" | "right";
  left_tabs: DualPanelTabDto[];
  left_active_index: number;
  right_tabs: DualPanelTabDto[];
  right_active_index: number;
}

export interface GraphNodeDto {
  id: string;
  kind: string;
  label: string;
  target_ref: string | null;
  x: number;
  y: number;
  pinned: boolean;
}

export interface GraphEdgeDto {
  id: string;
  source_id: string;
  target_id: string;
  kind: string;
  provenance: "auto" | "manual";
  rule: string | null;
  weight: number;
}

export interface GraphSnapshotDto {
  nodes: GraphNodeDto[];
  edges: GraphEdgeDto[];
  total_nodes: number;
  total_edges: number;
  truncated: boolean;
}

export interface RecomputeAutoLinksDto {
  added_edges: number;
  removed_edges: number;
  manual_edges_preserved: number;
}

export interface SearchHitDto {
  id: string;
  target: string;
  title: string;
  subtitle: string | null;
  path_or_ref: string | null;
  extension: string | null;
  size_bytes: number | null;
  modified_at: string | null;
  snippet: string | null;
  score: number;
}

export interface SearchResponseDto {
  query: string;
  total_hits: number;
  elapsed_ms: number;
  hits: SearchHitDto[];
}

export interface SearchRebuildDto {
  indexed_documents: number;
  elapsed_ms: number;
}

export interface CollectionDto {
  id: string;
  name: string;
  description: string | null;
  item_count: number;
  created_at: string;
}

export interface TagDto {
  id: string;
  name: string;
  color: string | null;
  created_at: string;
}

export interface CollectionsListDto {
  collections: CollectionDto[];
  tags: TagDto[];
}

export interface CollectionItemDto {
  item_id: string;
  item_kind: string;
  label: string;
  path_or_ref: string | null;
}

export interface SoundItemDto {
  id: string;
  name: string;
  file_path: string;
  category: string | null;
  duration_ms: number | null;
  volume: number;
  loop_enabled: boolean;
  shortcut: string | null;
  is_default: boolean;
  is_broken: boolean;
}

export interface ActiveTrackDto {
  sound_id: string;
  name: string;
  status: string;
  position_ms: number;
  duration_ms: number | null;
  volume: number;
  loop_enabled: boolean;
}

export interface PlaybackStateDto {
  mode: "concurrent" | "exclusive";
  active_tracks: ActiveTrackDto[];
  max_concurrent: number;
}

export interface SoundboardListDto {
  sounds: SoundItemDto[];
  playback_state: PlaybackStateDto;
}

export interface SoundboardBackupDto {
  exported_count: number;
  path: string;
}

export interface SoundboardRestoreDto {
  imported_count: number;
  skipped_count: number;
  broken_links: string[];
}

export interface VocabularyDeckDto {
  id: string;
  name: string;
  description: string | null;
  word_count: number;
  due_count: number;
  created_at: string;
}

export interface VocabularyWordWithStatusDto {
  id: string;
  deck_id: string;
  word: string;
  meaning: string;
  pronunciation: string | null;
  example: string | null;
  part_of_speech: string | null;
  memo: string | null;
  difficulty: string | null;
  status: string;
  streak: number;
  wrong_count: number;
  next_review_at: string | null;
  created_at: string;
}

export interface VocabularyImportReportDto {
  imported_count: number;
  duplicate_words: string[];
  invalid_rows: number[];
}

export interface QuizQuestionDto {
  vocabulary_id: string;
  mode: string;
  prompt_word: string;
  expected_meaning: string;
  choices: string[];
}

export interface SrsScheduleDto {
  vocabulary_id: string;
  status: string;
  interval_days: number;
  streak: number;
  wrong_count: number;
  next_review_at: string;
}

export interface SubmitAnswerResultDto {
  vocabulary_id: string;
  is_correct: boolean;
  expected_meaning: string;
  schedule: SrsScheduleDto;
}

export interface DailyLearningStatsDto {
  date: string;
  words_studied: number;
  correct_count: number;
  wrong_count: number;
  accuracy_rate: number;
  due_review_count: number;
  consecutive_days: number;
}

export interface PronounceResultDto {
  source: string;
  backend: string;
  spoken: boolean;
}

export interface VocabBackupDto {
  decks_exported: number;
  words_exported: number;
  path: string;
}

export interface VocabRestoreDto {
  decks_created: number;
  decks_skipped: number;
  words_imported: number;
  duplicate_words: string[];
}

export interface IndexingProgressDto {
  state: string;
  discovered: number;
  processed: number;
  skipped: number;
  failed: number;
  roots: string[];
  watcher_active: boolean;
}

export interface IndexingVerifyDto {
  checked_files: number;
  missing_removed: number;
  stale_reindexed: number;
}

export interface HomeStatsDto {
  total_files: number;
  total_nodes: number;
  total_edges: number;
  total_collections: number;
  total_tags: number;
  total_sounds: number;
  total_decks: number;
  total_words: number;
  due_words_count: number;
}

export interface HomeSummaryDto {
  app_info: AppInfoDto;
  modules: ModuleHealthDto[];
  favorites: FavoriteItemDto[];
  recent_files: FileItemDto[];
  indexing_progress: IndexingProgressDto;
  stats: HomeStatsDto;
  today_vocab: DailyLearningStatsDto;
}

export interface DbHealthDto {
  integrity_ok: boolean;
  schema_version: number;
  db_path: string;
}

export interface SettingsDto {
  theme: ThemeMode;
  layout_mode: UiLayoutMode;
  dual_panel_supported: boolean;
  platform: PlatformKind;
  max_concurrency: number;
  max_file_size_mb: number;
  indexed_roots: string[];
  ai_enabled: boolean;
  extensions: Array<{ id: string; name: string; version: string; enabled: boolean }>;
  sync_status: FutureCapabilityStatusDto;
  ai_status: FutureCapabilityStatusDto;
  db_health: DbHealthDto;
}

export interface DbIntegrityCheckDto {
  integrity_ok: boolean;
  schema_version: number;
  checked_at: string;
}
