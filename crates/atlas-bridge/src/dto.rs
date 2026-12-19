//! JSON-serializable Request/Response DTOs shared across `atlas-bridge`, `src-tauri`, and `ui/`.
//!
//! All field names strictly use `snake_case` to match the Phase 8 IPC specification.

use serde::{Deserialize, Serialize};

use crate::future_stubs::{AiStatusDto, SyncStatusDto};

// ---------------------------------------------------------------------------
// 1. System / Home
// ---------------------------------------------------------------------------

/// Top-level application platform, layout, theme, and capability summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfoDto {
    /// Semantic version string (`0.1.0`).
    pub version: String,
    /// `"windows" | "linux" | "android"`.
    pub platform: String,
    /// `"desktop_dual_panel" | "desktop_explorer" | "mobile_single_panel"`.
    pub layout_mode: String,
    /// True on Windows/Linux, strictly `false` on Android (spec.md 7.2 & 13.4).
    pub dual_panel_supported: bool,
    /// Default root directory for local file browsing.
    pub root_dir: String,
    /// Internal Atlas data directory.
    pub data_dir: String,
    /// Active UI theme (`"light" | "dark"`).
    pub theme: String,
    /// Whether optional future AI is enabled (`false` in v0.1.0).
    pub ai_enabled: bool,
    /// Future Atlas Sync status stub (spec.md 15).
    pub sync_status: SyncStatusDto,
    /// Future Atlas AI status stub (spec.md 16).
    pub ai_status: AiStatusDto,
}

/// Registered module health status row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleStatusDto {
    /// Module slug ID.
    pub id: String,
    /// Module display name.
    pub name: String,
    /// Health string (`"running"`, `"stopped"`, `"disabled"`, `"degraded"`, `"faulted"`).
    pub health: String,
}

/// High-level local workspace counters shown on Home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeStatsDto {
    /// Total indexed files.
    pub total_files: u64,
    /// Total knowledge graph nodes.
    pub total_nodes: u64,
    /// Total knowledge graph edges.
    pub total_edges: u64,
    /// Total collections.
    pub total_collections: u64,
    /// Total tags.
    pub total_tags: u64,
    /// Total soundboard sounds.
    pub total_sounds: u64,
    /// Total vocabulary decks.
    pub total_decks: u64,
    /// Total vocabulary words.
    pub total_words: u64,
    /// Vocabulary words currently due for review.
    pub due_words_count: u64,
}

/// Aggregated payload for the Home screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HomeSummaryDto {
    /// Application platform and capability info.
    pub app_info: AppInfoDto,
    /// Health status for every registered Atlas module.
    pub modules: Vec<ModuleStatusDto>,
    /// Bookmarked files and folders.
    pub favorites: Vec<FavoriteItemDto>,
    /// Recently modified indexed files.
    pub recent_files: Vec<FileItemDto>,
    /// Latest indexing progress snapshot.
    pub indexing_progress: IndexingProgressDto,
    /// Workspace entity counts.
    pub stats: HomeStatsDto,
    /// Today's vocabulary learning summary.
    pub today_vocab: DailyLearningStatsDto,
}

// ---------------------------------------------------------------------------
// 2. Files
// ---------------------------------------------------------------------------

/// Bookmarked local file or directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavoriteItemDto {
    /// Local path string.
    pub path: String,
    /// Display label.
    pub label: String,
    /// Whether the target is currently a directory.
    pub is_dir: bool,
}

/// Single entry inside a directory listing or recent files view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileItemDto {
    /// Absolute local path string.
    pub path: String,
    /// Base file or folder name.
    pub name: String,
    /// True if entry is a directory.
    pub is_dir: bool,
    /// Byte size (`0` for directories).
    pub size_bytes: u64,
    /// Lowercase extension without dot, if any.
    pub extension: Option<String>,
    /// RFC3339 modification timestamp, if available.
    pub modified_at: Option<String>,
    /// True if hidden by OS convention.
    pub is_hidden: bool,
    /// True if currently bookmarked in favorites.
    pub is_favorite: bool,
}

/// Clickable directory breadcrumb segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BreadcrumbDto {
    /// Display segment name.
    pub name: String,
    /// Full path string represented by this segment.
    pub path: String,
}

/// Request payload for `files_list_dir`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FilesListDirRequest {
    /// Target directory path.
    pub path: String,
    /// `"name" | "size" | "modified_at" | "extension"`.
    pub sort_by: Option<String>,
    /// Descending sort toggle.
    pub descending: Option<bool>,
    /// Optional case-insensitive name substring filter.
    pub filter_query: Option<String>,
    /// Whether to include hidden entries.
    pub include_hidden: Option<bool>,
}

/// Response payload for `files_list_dir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryListingDto {
    /// Resolved directory path.
    pub current_path: String,
    /// Parent directory path if navigable within root.
    pub parent_path: Option<String>,
    /// Breadcrumb trail.
    pub breadcrumbs: Vec<BreadcrumbDto>,
    /// Filtered and sorted entries.
    pub entries: Vec<FileItemDto>,
    /// Total entries returned.
    pub total_count: usize,
}

/// Request payload for `files_preview`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilesPreviewRequest {
    /// File path to preview.
    pub path: String,
}

/// Safe bounded preview payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePreviewDto {
    /// File path.
    pub path: String,
    /// Base file name.
    pub name: String,
    /// `"text" | "markdown" | "json" | "csv" | "image" | "audio" | "binary"`.
    pub kind: String,
    /// Total file size in bytes.
    pub size_bytes: u64,
    /// Safe MIME hint.
    pub mime_hint: String,
    /// Bounded UTF-8 text preview if textual.
    pub text_content: Option<String>,
    /// True if file exceeded preview byte cap.
    pub truncated: bool,
}

/// Request payload for `files_properties`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilesPropertiesRequest {
    /// Target path.
    pub path: String,
    /// Whether to compute streaming SHA-256 hash.
    pub compute_hash: Option<bool>,
}

/// Detailed file or folder metadata properties.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePropertiesDto {
    /// Resolved path.
    pub path: String,
    /// Base file name.
    pub name: String,
    /// True if directory.
    pub is_dir: bool,
    /// Byte size.
    pub size_bytes: u64,
    /// Extension without dot.
    pub extension: Option<String>,
    /// RFC3339 modified timestamp.
    pub modified_at: Option<String>,
    /// RFC3339 created timestamp.
    pub created_at: Option<String>,
    /// Readonly flag.
    pub readonly: bool,
    /// Optional hex SHA-256 hash.
    pub sha256: Option<String>,
}

/// Request payload for `files_create_dir`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilesCreateDirRequest {
    /// Parent directory path.
    pub parent_path: String,
    /// New directory name.
    pub name: String,
}

/// Request payload for `files_create_file`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilesCreateFileRequest {
    /// Parent directory path.
    pub parent_path: String,
    /// New file name.
    pub name: String,
    /// Optional initial UTF-8 content.
    pub content: Option<String>,
}

/// Request payload for `files_rename`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilesRenameRequest {
    /// Existing path.
    pub path: String,
    /// New base name.
    pub new_name: String,
}

/// Request payload for `files_copy` and `files_move`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilesCopyMoveRequest {
    /// Source file or folder path.
    pub source_path: String,
    /// Target directory path.
    pub target_dir: String,
    /// `"rename" | "overwrite" | "skip"` (defaults to `"rename"`).
    pub conflict_policy: Option<String>,
}

/// Result of a copy or move operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOpResultDto {
    /// Final destination path.
    pub destination_path: String,
    /// True if skipped due to `ConflictPolicy::Skip`.
    pub skipped: bool,
}

/// Request payload for `files_delete`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilesDeleteRequest {
    /// Target path to delete.
    pub path: String,
    /// If true, moves to Atlas managed trash; if false, deletes permanently.
    pub to_trash: bool,
    /// Must be `true` to confirm destructive deletion (enforces `ConsentToken`).
    pub confirmed: bool,
}

/// Result of `files_delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesDeleteResponse {
    /// True when deleted or trashed.
    pub deleted: bool,
    /// Managed trash entry ID when `to_trash == true`.
    pub trashed_id: Option<String>,
}

/// Request payload for `files_toggle_favorite`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilesToggleFavoriteRequest {
    /// Path to bookmark or unbookmark.
    pub path: String,
    /// Optional custom label.
    pub label: Option<String>,
}

/// Response payload for `files_toggle_favorite`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesToggleFavoriteResponse {
    /// Resulting bookmark status for the path.
    pub is_favorite: bool,
    /// Updated full favorites list.
    pub favorites: Vec<FavoriteItemDto>,
}

/// Request payload for `files_find_duplicates`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilesFindDuplicatesRequest {
    /// Root directory to scan.
    pub root_path: String,
}

/// Group of byte-identical duplicate files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateGroupDto {
    /// Hex SHA-256 digest.
    pub sha256: String,
    /// Byte size per file.
    pub size_bytes: u64,
    /// Matching local paths.
    pub paths: Vec<String>,
}

// ---------------------------------------------------------------------------
// 3. Dual Panel (Desktop Only)
// ---------------------------------------------------------------------------

/// Single tab in a Dual Panel pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelTabDto {
    /// Unique tab UUID.
    pub id: String,
    /// Display title.
    pub title: String,
    /// Current directory path.
    pub path: String,
}

/// Complete Dual Panel state snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DualPanelStateDto {
    /// False on Android; true on Desktop.
    pub supported: bool,
    /// `"left" | "right"`.
    pub active_side: String,
    /// Left pane tabs.
    pub left_tabs: Vec<PanelTabDto>,
    /// Active left tab index.
    pub left_active_index: usize,
    /// Right pane tabs.
    pub right_tabs: Vec<PanelTabDto>,
    /// Active right tab index.
    pub right_active_index: usize,
}

/// Request payload for `dual_panel_open_tab` and `dual_panel_navigate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DualPanelPathRequest {
    /// `"left" | "right"`.
    pub side: String,
    /// Target directory path.
    pub path: String,
}

/// Request payload for `dual_panel_close_tab`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DualPanelCloseTabRequest {
    /// `"left" | "right"`.
    pub side: String,
    /// Tab index to close.
    pub index: usize,
}

/// Request payload for `dual_panel_set_active`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DualPanelSetActiveRequest {
    /// `"left" | "right"`.
    pub side: String,
    /// Optional tab index to activate on that side.
    pub tab_index: Option<usize>,
}

/// Request payload for `dual_panel_transfer`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DualPanelTransferRequest {
    /// Source entry path inside `source_side`.
    pub source_path: String,
    /// `"left" | "right"`.
    pub source_side: String,
    /// `"copy" | "move"`.
    pub operation: String,
    /// `"rename" | "overwrite" | "skip"`.
    pub conflict_policy: Option<String>,
}

// ---------------------------------------------------------------------------
// 4. Knowledge Graph
// ---------------------------------------------------------------------------

/// 2D node representation for Knowledge Graph rendering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphNodeDto {
    /// Node UUID.
    pub id: String,
    /// `"file" | "folder" | "document" | "note" | "tag" | "collection"`.
    pub kind: String,
    /// Display title.
    pub label: String,
    /// Optional linked file/entity reference.
    pub target_ref: Option<String>,
    /// 2D X coordinate.
    pub x: f64,
    /// 2D Y coordinate.
    pub y: f64,
    /// True if manually pinned by the user.
    pub pinned: bool,
}

/// Edge representation distinguishing automatic vs protected manual provenance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphEdgeDto {
    /// Edge UUID.
    pub id: String,
    /// Source node UUID.
    pub source_id: String,
    /// Target node UUID.
    pub target_id: String,
    /// `"related" | "contains" | "references" | "parent_of" | "child_of" | "tagged_with" | "user_defined"`.
    pub kind: String,
    /// `"auto" | "manual"`.
    pub provenance: String,
    /// Auto-link rule slug when `provenance == "auto"`.
    pub rule: Option<String>,
    /// Edge visual weight.
    pub weight: f64,
}

/// Request payload for `graph_get_snapshot`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GraphSnapshotRequest {
    /// Optional node title search substring.
    pub query: Option<String>,
    /// Optional list of node kind slugs.
    pub node_kinds: Option<Vec<String>>,
    /// Progressive rendering cap (defaults to 250).
    pub max_nodes: Option<usize>,
}

/// Filtered 2D knowledge graph snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphSnapshotDto {
    /// Visible nodes.
    pub nodes: Vec<GraphNodeDto>,
    /// Edges connecting visible nodes.
    pub edges: Vec<GraphEdgeDto>,
    /// Total nodes matching filter before truncation.
    pub total_nodes: usize,
    /// Total edges matching filter before truncation.
    pub total_edges: usize,
    /// True if progressive rendering truncated the node list.
    pub truncated: bool,
}

/// Request payload for `graph_create_node`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphCreateNodeRequest {
    /// Node kind slug.
    pub kind: String,
    /// Display label.
    pub label: String,
    /// Optional linked file UUID.
    pub target_ref: Option<String>,
}

/// Request payload for `graph_delete_node`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphDeleteNodeRequest {
    /// Node UUID.
    pub node_id: String,
    /// Explicit confirmation flag.
    pub confirmed: bool,
}

/// Request payload for `graph_add_manual_edge`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphAddManualEdgeRequest {
    /// Source node UUID.
    pub source_id: String,
    /// Target node UUID.
    pub target_id: String,
    /// Edge kind slug.
    pub kind: String,
}

/// Request payload for `graph_delete_edge`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphDeleteEdgeRequest {
    /// Edge UUID.
    pub edge_id: String,
    /// Explicit confirmation flag.
    pub confirmed: bool,
}

/// Generic delete result payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletedResponse {
    /// True if entity was deleted.
    pub deleted: bool,
}

/// Result of `graph_recompute_auto_links`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecomputeAutoLinksResponse {
    /// Number of automatic edges created/present.
    pub added_edges: u64,
    /// Number of stale automatic edges removed.
    pub removed_edges: u64,
    /// Number of protected manual edges preserved intact.
    pub manual_edges_preserved: u64,
}

/// Single node position persisted in layout save requests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeLayoutPositionDto {
    /// Node UUID.
    pub node_id: String,
    /// X coordinate.
    pub x: f64,
    /// Y coordinate.
    pub y: f64,
    /// Pin state.
    pub pinned: bool,
}

/// Request payload for `graph_save_layout`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphSaveLayoutRequest {
    /// Node positions to persist.
    pub positions: Vec<NodeLayoutPositionDto>,
}

/// Response payload for `graph_save_layout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphSaveLayoutResponse {
    /// Count of persisted node positions.
    pub saved_count: usize,
}

/// Request payload for `graph_compute_layout`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GraphComputeLayoutRequest {
    /// Canvas width hint.
    pub width: Option<f64>,
    /// Canvas height hint.
    pub height: Option<f64>,
    /// Maximum force-layout iterations.
    pub iterations: Option<usize>,
}

// ---------------------------------------------------------------------------
// 5. Search
// ---------------------------------------------------------------------------

/// Request payload for `search_query`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchQueryRequest {
    /// Query text.
    pub query: String,
    /// Target slugs (all 11 targets supported).
    pub targets: Option<Vec<String>>,
    /// Lowercase extension filters.
    pub extensions: Option<Vec<String>>,
    /// Minimum size in bytes.
    pub min_size: Option<u64>,
    /// Maximum size in bytes.
    pub max_size: Option<u64>,
    /// `"relevance" | "modified_desc" | "modified_asc" | "size_desc" | "size_asc" | "name_asc"`.
    pub sort_by: Option<String>,
    /// Max hits to return.
    pub limit: Option<usize>,
    /// Pagination offset.
    pub offset: Option<usize>,
}

/// Single unified search hit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHitDto {
    /// Document ID.
    pub id: String,
    /// Search target slug.
    pub target: String,
    /// Display title.
    pub title: String,
    /// Optional secondary subtitle.
    pub subtitle: Option<String>,
    /// Local path or entity reference.
    pub path_or_ref: String,
    /// Optional extension.
    pub extension: Option<String>,
    /// Optional byte size.
    pub size_bytes: Option<u64>,
    /// Optional RFC3339 modified timestamp.
    pub modified_at: Option<String>,
    /// Highlighted preview snippet.
    pub snippet: Option<String>,
    /// Relevance score.
    pub score: f32,
}

/// Unified search response payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResponseDto {
    /// Original query text.
    pub query: String,
    /// Total hits.
    pub total_hits: u64,
    /// Execution time in milliseconds.
    pub elapsed_ms: u64,
    /// Paginated search hits.
    pub hits: Vec<SearchHitDto>,
}

/// Result of `search_rebuild_index`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchRebuildResponse {
    /// Total documents indexed into Tantivy.
    pub indexed_documents: u64,
    /// Elapsed rebuild duration in milliseconds.
    pub elapsed_ms: u64,
}

// ---------------------------------------------------------------------------
// 6. Collections & Tags
// ---------------------------------------------------------------------------

/// Collection summary row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionDto {
    /// Collection UUID.
    pub id: String,
    /// Collection name.
    pub name: String,
    /// Optional description.
    pub description: Option<String>,
    /// Number of member items.
    pub item_count: usize,
    /// RFC3339 creation timestamp.
    pub created_at: String,
}

/// Tag summary row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagDto {
    /// Tag UUID.
    pub id: String,
    /// Tag name.
    pub name: String,
    /// Optional hex color.
    pub color: Option<String>,
    /// RFC3339 creation timestamp.
    pub created_at: String,
}

/// Combined collections & tags list payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionsListDto {
    /// All collections.
    pub collections: Vec<CollectionDto>,
    /// All tags.
    pub tags: Vec<TagDto>,
}

/// Request payload for `collections_create`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionsCreateRequest {
    /// Collection name.
    pub name: String,
    /// Optional description.
    pub description: Option<String>,
}

/// Request payload for `collections_delete` and `tags_delete`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfirmIdDeleteRequest {
    /// Entity UUID.
    pub id: String,
    /// Explicit confirmation flag.
    pub confirmed: bool,
}

/// Request payload for `collections_list_items`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionItemsRequest {
    /// Collection UUID.
    pub collection_id: String,
}

/// Single item inside a collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionItemDto {
    /// Member node UUID.
    pub item_id: String,
    /// Node kind slug.
    pub item_kind: String,
    /// Display title.
    pub label: String,
    /// Optional file path or reference.
    pub path_or_ref: Option<String>,
}

/// Request payload for `collections_add_item`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionAddItemRequest {
    /// Collection UUID.
    pub collection_id: String,
    /// Node UUID (or label if creating an ad-hoc item).
    pub item_id: String,
    /// Node kind slug.
    pub item_kind: String,
}

/// Response payload for `collections_add_item`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddedResponse {
    /// True when added.
    pub added: bool,
}

/// Request payload for `collections_remove_item`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionRemoveItemRequest {
    /// Collection UUID.
    pub collection_id: String,
    /// Member node UUID.
    pub item_id: String,
}

/// Response payload for `collections_remove_item`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedResponse {
    /// True when removed.
    pub removed: bool,
}

/// Request payload for `tags_create`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagsCreateRequest {
    /// Tag name.
    pub name: String,
    /// Optional hex color.
    pub color: Option<String>,
}

// ---------------------------------------------------------------------------
// 7. Soundboard
// ---------------------------------------------------------------------------

/// Soundboard library item representation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundItemDto {
    /// Sound UUID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Local MP3 file path.
    pub file_path: String,
    /// Category label.
    pub category: String,
    /// Optional duration in milliseconds.
    pub duration_ms: Option<u64>,
    /// Default/current volume (`0.0..=1.0`).
    pub volume: f32,
    /// Loop toggle.
    pub loop_enabled: bool,
    /// Optional keyboard shortcut.
    pub shortcut: Option<String>,
    /// True for built-in seeded sounds.
    pub is_default: bool,
    /// True when original backing file is missing on disk.
    pub is_broken: bool,
}

/// Active or paused playback track representation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveTrackDto {
    /// Sound UUID.
    pub sound_id: String,
    /// Sound display name.
    pub name: String,
    /// `"playing" | "paused" | "stopped"`.
    pub status: String,
    /// Current playback offset in milliseconds.
    pub position_ms: u64,
    /// Total duration in milliseconds, if known.
    pub duration_ms: Option<u64>,
    /// Linear gain (`0.0..=1.0`).
    pub volume: f32,
    /// Loop toggle.
    pub loop_enabled: bool,
}

/// Playback engine snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackStateDto {
    /// `"concurrent" | "exclusive"`.
    pub mode: String,
    /// Currently active/paused tracks.
    pub active_tracks: Vec<ActiveTrackDto>,
    /// Configured maximum concurrent voices.
    pub max_concurrent: usize,
}

/// Combined soundboard library + playback state response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundboardListDto {
    /// All registered sounds.
    pub sounds: Vec<SoundItemDto>,
    /// Active playback state.
    pub playback_state: PlaybackStateDto,
}

/// Request payload for `soundboard_import_mp3`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoundboardImportRequest {
    /// Source local `.mp3` path.
    pub source_path: String,
    /// Optional custom name (defaults to filename stem).
    pub name: Option<String>,
    /// Optional category.
    pub category: Option<String>,
    /// `"reference_original" | "copy_to_library"`.
    pub import_mode: String,
    /// Optional keyboard shortcut.
    pub shortcut: Option<String>,
}

/// Request payload for `soundboard_update`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoundboardUpdateRequest {
    /// Sound UUID.
    pub id: String,
    /// Optional new name.
    pub name: Option<String>,
    /// Optional new category.
    pub category: Option<String>,
    /// Optional volume preference (`0.0..=1.0`).
    pub volume: Option<f32>,
    /// Optional loop preference.
    pub loop_enabled: Option<bool>,
    /// Optional shortcut update.
    pub shortcut: Option<String>,
}

/// Request payload for `soundboard_delete`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoundboardDeleteRequest {
    /// Sound UUID.
    pub id: String,
    /// Optional flag for copied file removal (atlas-soundboard enforces library confinement).
    pub delete_copied_file: Option<bool>,
    /// Explicit confirmation flag (`ConsentToken`).
    pub confirmed: bool,
}

/// Single ID request for soundboard play/pause/stop.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoundIdRequest {
    /// Sound UUID.
    pub id: String,
}

/// Request payload for `soundboard_seek`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoundboardSeekRequest {
    /// Sound UUID.
    pub id: String,
    /// Target offset in milliseconds.
    pub position_ms: u64,
}

/// Request payload for `soundboard_set_volume`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoundboardVolumeRequest {
    /// Sound UUID.
    pub id: String,
    /// Linear volume in `0.0..=1.0`.
    pub volume: f32,
}

/// Request payload for `soundboard_set_mode`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoundboardModeRequest {
    /// `"concurrent" | "exclusive"`.
    pub mode: String,
}

/// Request payload for `soundboard_trigger_shortcut`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoundboardShortcutRequest {
    /// Shortcut string (e.g. `"Ctrl+1"`).
    pub shortcut: String,
}

/// Request payload for `soundboard_backup`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoundboardBackupRequest {
    /// Destination manifest JSON path.
    pub destination_path: String,
}

/// Response payload for `soundboard_backup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoundboardBackupResponse {
    /// Count of exported sounds.
    pub exported_count: usize,
    /// Written manifest path.
    pub path: String,
}

/// Request payload for `soundboard_restore`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoundboardRestoreRequest {
    /// Manifest JSON file path.
    pub manifest_path: String,
    /// Whether existing sounds may be overwritten.
    pub overwrite_existing: bool,
}

/// Response payload for `soundboard_restore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoundboardRestoreResponse {
    /// Count of imported sounds.
    pub imported_count: usize,
    /// Count of skipped sounds.
    pub skipped_count: usize,
    /// Paths or names of sounds with missing backing files.
    pub broken_links: Vec<String>,
}

// ---------------------------------------------------------------------------
// 8. Vocabulary
// ---------------------------------------------------------------------------

/// Vocabulary deck summary with word and due review counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabularyDeckDto {
    /// Deck UUID.
    pub id: String,
    /// Deck title.
    pub name: String,
    /// Optional description.
    pub description: Option<String>,
    /// Total words in deck.
    pub word_count: usize,
    /// Words currently due for review.
    pub due_count: usize,
    /// RFC3339 creation timestamp.
    pub created_at: String,
}

/// Request payload for `vocab_create_deck`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VocabCreateDeckRequest {
    /// Deck title.
    pub name: String,
    /// Optional description.
    pub description: Option<String>,
}

/// Request payload for `vocab_rename_deck`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VocabRenameDeckRequest {
    /// Deck UUID.
    pub deck_id: String,
    /// New title.
    pub new_name: String,
    /// Optional new description.
    pub new_description: Option<String>,
}

/// Request payload for `vocab_delete_deck`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VocabDeleteDeckRequest {
    /// Deck UUID.
    pub deck_id: String,
    /// Explicit confirmation flag (`ConsentToken`).
    pub confirmed: bool,
}

/// Request payload for `vocab_list_words`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VocabListWordsRequest {
    /// Optional deck UUID filter.
    pub deck_id: Option<String>,
    /// Optional search query across word, meaning, example.
    pub query: Option<String>,
}

/// Vocabulary entry enriched with current SRS mastery status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabularyWordWithStatusDto {
    /// Word UUID.
    pub id: String,
    /// Owning deck UUID.
    pub deck_id: String,
    /// English word.
    pub word: String,
    /// Korean meaning.
    pub meaning: String,
    /// Optional phonetic notation.
    pub pronunciation: Option<String>,
    /// Optional example sentence.
    pub example: Option<String>,
    /// Optional part of speech slug.
    pub part_of_speech: Option<String>,
    /// Optional personal memo.
    pub memo: Option<String>,
    /// Optional difficulty slug (`"easy" | "medium" | "hard"`).
    pub difficulty: Option<String>,
    /// SRS mastery status (`"new" | "learning" | "due_for_review" | "mastered"`).
    pub status: String,
    /// Current correct answer streak.
    pub streak: u32,
    /// Total wrong answers.
    pub wrong_count: u32,
    /// Next review RFC3339 timestamp, if scheduled.
    pub next_review_at: Option<String>,
    /// RFC3339 creation timestamp.
    pub created_at: String,
}

/// Request payload for `vocab_add_word` and `vocab_update_word`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VocabUpsertWordRequest {
    /// Required for `vocab_update_word`, omitted for `vocab_add_word`.
    pub id: Option<String>,
    /// Owning deck UUID.
    pub deck_id: String,
    /// English word.
    pub word: String,
    /// Korean meaning.
    pub meaning: String,
    /// Optional pronunciation.
    pub pronunciation: Option<String>,
    /// Optional example sentence.
    pub example: Option<String>,
    /// Optional part of speech slug.
    pub part_of_speech: Option<String>,
    /// Optional memo.
    pub memo: Option<String>,
    /// Optional difficulty slug.
    pub difficulty: Option<String>,
}

/// Request payload for `vocab_import_bulk`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VocabImportBulkRequest {
    /// Target deck UUID.
    pub deck_id: String,
    /// Multi-line text (`word, meaning` or `word - meaning`).
    pub raw_lines: String,
}

/// Request payload for `vocab_import_csv` and `vocab_export_csv`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VocabCsvPathRequest {
    /// Target deck UUID.
    pub deck_id: String,
    /// Local CSV path.
    pub csv_path: String,
}

/// Response payload for `vocab_export_csv`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabCsvExportResponse {
    /// Number of exported word rows.
    pub exported_count: u64,
    /// Exported CSV file path.
    pub path: String,
}

/// Request payload for `vocab_import_from_deck`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VocabImportFromDeckRequest {
    /// Source deck UUID.
    pub source_deck_id: String,
    /// Target deck UUID.
    pub target_deck_id: String,
}

/// Import report for bulk/CSV/existing-deck imports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabularyImportReportDto {
    /// Successfully imported count.
    pub imported_count: u64,
    /// Skipped duplicate words.
    pub duplicate_words: Vec<String>,
    /// 1-based invalid row numbers.
    pub invalid_rows: Vec<usize>,
}

/// Request payload for `vocab_build_quiz`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VocabBuildQuizRequest {
    /// Deck UUID.
    pub deck_id: String,
    /// `"flashcard" | "multiple_choice" | "subjective" | "random" | "wrong_answer_review"`.
    pub mode: String,
    /// Question count (`>= 1`).
    pub count: usize,
}

/// Quiz question DTO including expected meaning for flashcard reveal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuizQuestionDto {
    /// Target vocabulary UUID.
    pub vocabulary_id: String,
    /// Study mode slug.
    pub mode: String,
    /// English prompt word.
    pub prompt_word: String,
    /// Expected Korean meaning (revealed on flip/grade).
    pub expected_meaning: String,
    /// Multiple-choice candidate meanings.
    pub choices: Vec<String>,
}

/// Request payload for `vocab_submit_answer`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VocabSubmitAnswerRequest {
    /// Target vocabulary UUID.
    pub vocabulary_id: String,
    /// Study mode slug.
    pub mode: String,
    /// Typed or selected answer (for quiz modes).
    pub user_answer: Option<String>,
    /// Explicit memorization flag (for flashcard mode).
    pub memorized: Option<bool>,
}

/// SRS schedule DTO returned after grading or flashcard review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SrsScheduleDto {
    /// Vocabulary UUID.
    pub vocabulary_id: String,
    /// `"new" | "learning" | "due_for_review" | "mastered"`.
    pub status: String,
    /// Interval in days.
    pub interval_days: u32,
    /// Current streak.
    pub streak: u32,
    /// Total wrong answers.
    pub wrong_count: u32,
    /// RFC3339 next review timestamp.
    pub next_review_at: String,
}

/// Result of `vocab_submit_answer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuizSubmitResultDto {
    /// Vocabulary UUID.
    pub vocabulary_id: String,
    /// Whether the submission was correct/memorized.
    pub is_correct: bool,
    /// Canonical expected meaning.
    pub expected_meaning: String,
    /// Updated SRS schedule.
    pub schedule: SrsScheduleDto,
}

/// Request payload for `vocab_daily_stats`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VocabDailyStatsRequest {
    /// Optional `YYYY-MM-DD` date string (defaults to today UTC).
    pub date: Option<String>,
}

/// Daily vocabulary learning statistics DTO.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyLearningStatsDto {
    /// `YYYY-MM-DD` date string.
    pub date: String,
    /// Distinct words studied on `date`.
    pub words_studied: u64,
    /// Correct answers.
    pub correct_count: u64,
    /// Wrong answers.
    pub wrong_count: u64,
    /// Accuracy rate (`0.0..=1.0`).
    pub accuracy_rate: f32,
    /// Total words due for review.
    pub due_review_count: u64,
    /// Consecutive daily study streak.
    pub consecutive_days: u32,
}

/// Request payload for `vocab_pronounce_offline`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VocabPronounceRequest {
    /// English word to pronounce offline.
    pub word: String,
}

/// Response payload for `vocab_pronounce_offline`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabPronounceResponse {
    /// `"local_asset" | "offline_platform_tts"`.
    pub source: String,
    /// Offline backend name.
    pub backend: String,
    /// True if dispatched cleanly offline.
    pub spoken: bool,
}

/// Request payload for `vocab_backup`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VocabBackupRequest {
    /// Destination JSON backup path.
    pub destination_path: String,
}

/// Response payload for `vocab_backup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabBackupResponse {
    /// Number of exported decks.
    pub decks_exported: usize,
    /// Number of exported words.
    pub words_exported: usize,
    /// Written backup path.
    pub path: String,
}

/// Request payload for `vocab_restore`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VocabRestoreRequest {
    /// Backup JSON path.
    pub backup_path: String,
    /// Whether existing decks with matching IDs may be overwritten.
    pub overwrite_decks: bool,
}

/// Response payload for `vocab_restore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabRestoreResponse {
    /// Newly created deck count.
    pub decks_created: usize,
    /// Skipped existing deck count.
    pub decks_skipped: usize,
    /// Imported word count.
    pub words_imported: u64,
    /// Duplicate words skipped.
    pub duplicate_words: Vec<String>,
}

// ---------------------------------------------------------------------------
// 9. Settings
// ---------------------------------------------------------------------------

/// Database health block inside Settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbHealthDto {
    /// Result of SQLite `PRAGMA integrity_check`.
    pub integrity_ok: bool,
    /// Applied SQLite schema migration version.
    pub schema_version: u32,
    /// Database file path string.
    pub db_path: String,
}

/// Registered extension summary aligned with the Settings UI DTO contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionSummaryDto {
    /// Stable extension UUID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Extension version string.
    pub version: String,
    /// Extension kind slug.
    pub kind: String,
    /// True when the verified extension is active in the host.
    pub enabled: bool,
    /// Whether integrity/signature verification passed.
    pub security_verified: bool,
    /// MIT-compatible SPDX license identifier.
    pub license: String,
}

/// Complete application settings snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsDto {
    /// `"light" | "dark"`.
    pub theme: String,
    /// Active UI layout mode slug.
    pub layout_mode: String,
    /// False on Android; true on Desktop.
    pub dual_panel_supported: bool,
    /// `"windows" | "linux" | "android"`.
    pub platform: String,
    /// Max background concurrency.
    pub max_concurrency: usize,
    /// Max indexed file size in MiB.
    pub max_file_size_mb: u64,
    /// Configured indexing roots.
    pub indexed_roots: Vec<String>,
    /// AI toggle (`false` in v0.1.0).
    pub ai_enabled: bool,
    /// Registered verified extension summaries.
    pub extensions: Vec<ExtensionSummaryDto>,
    /// Future Sync status stub.
    pub sync_status: SyncStatusDto,
    /// Future Local AI status stub.
    pub ai_status: AiStatusDto,
    /// SQLite database health summary.
    pub db_health: DbHealthDto,
}

/// Request payload for `settings_update`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SettingsUpdateRequest {
    /// Optional `"light" | "dark"`.
    pub theme: Option<String>,
    /// Optional layout mode slug (rejected if attempting desktop dual panel on Android).
    pub layout_mode: Option<String>,
    /// Optional max concurrency (`>= 1`).
    pub max_concurrency: Option<usize>,
    /// Optional max file size in MiB (`>= 1`).
    pub max_file_size_mb: Option<u64>,
    /// Optional replacement list of indexed root directories.
    pub indexed_roots: Option<Vec<String>>,
}

/// Result of `settings_db_integrity`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbIntegrityResponse {
    /// True if SQLite integrity check returned ok.
    pub integrity_ok: bool,
    /// Applied schema version.
    pub schema_version: u32,
    /// RFC3339 check timestamp.
    pub checked_at: String,
}

/// Request payload for `settings_db_backup`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DbBackupRequest {
    /// Local backup file destination path.
    pub destination_path: String,
}

/// Response payload for `settings_db_backup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbBackupResponse {
    /// Backup path.
    pub path: String,
    /// True if succeeded.
    pub backed_up: bool,
}

/// Request payload for `settings_db_restore`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DbRestoreRequest {
    /// Local backup file path.
    pub backup_path: String,
    /// Explicit confirmation flag (`ConsentToken`).
    pub confirmed: bool,
}

/// Response payload for `settings_db_restore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbRestoreResponse {
    /// True if restored cleanly.
    pub restored: bool,
    /// Integrity check status after restore.
    pub integrity_ok: bool,
}

// ---------------------------------------------------------------------------
// 10. Indexing Monitor
// ---------------------------------------------------------------------------

/// Live indexing progress snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexingProgressDto {
    /// `"idle" | "running" | "paused" | "cancelled" | "completed" | "failed"`.
    pub state: String,
    /// Discovered file count.
    pub discovered: u64,
    /// Processed file count.
    pub processed: u64,
    /// Skipped file count.
    pub skipped: u64,
    /// Failed file count.
    pub failed: u64,
    /// Active monitored roots.
    pub roots: Vec<String>,
    /// True if filesystem watcher is active.
    pub watcher_active: bool,
}

/// Request payload for `indexing_start`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IndexingStartRequest {
    /// Optional explicit list of root directories to index (defaults to configured `indexed_roots`).
    pub roots: Option<Vec<String>>,
}

/// Response payload for `indexing_verify`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexingVerifyResponse {
    /// Total indexed files checked.
    pub checked_files: u64,
    /// Files marked missing because they vanished from disk.
    pub missing_removed: u64,
    /// Stale or newly discovered files reindexed.
    pub stale_reindexed: u64,
}
