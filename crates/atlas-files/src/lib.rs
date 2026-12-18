//! Atlas Files — local file manager, Explorer/Dual Panel contracts, and safe file operation APIs.
//!
//! Covers spec.md Section 7:
//! - Explorer Mode & Dual Panel Mode (single panel enforced on Android)
//! - Safe file operations with explicit [`ConsentToken`] for deletions
//! - Conflict policies, batch progress, favorites, hashing, and duplicate detection

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use atlas_core::{
    AtlasError, AtlasResult, ConsentToken, FileId, Module, ModuleContext, ModuleDescriptor,
    ModuleHealth, ModuleId, PlatformKind, UiLayoutMode,
};

pub mod dual_panel;
pub mod explorer;
pub mod favorites;
pub mod operations;
pub mod preview;

pub use dual_panel::{DualPanelState, PanelSnapshot, PanelTab};
pub use explorer::{BreadcrumbItem, FolderTreeNode, LocalFileExplorer, MAX_FOLDER_TREE_DEPTH};
pub use favorites::{FavoritesStore, InMemoryFavoritesStore, JsonFileFavoritesStore};
pub use operations::{
    BatchProgressCallback, LocalFileService, TrashEntry, DELETE_CONSENT_ACTION,
    EMPTY_TRASH_CONSENT_ACTION,
};
pub use preview::{FilePreview, FilePreviewer, PreviewKind, PreviewMetadata, SafeFilePreviewer};

/// Active file-browser presentation mode (spec.md 7.2 & 13.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileViewMode {
    /// Desktop Explorer layout (tree, list, breadcrumbs, details, preview).
    Explorer,
    /// Desktop Dual Panel layout (independent left/right panes and tabs).
    DualPanel,
    /// Mobile single-panel layout (required on Android).
    MobileSinglePanel,
}

impl FileViewMode {
    /// Selects a platform-safe view mode from [`PlatformKind`] and [`UiLayoutMode`].
    #[must_use]
    pub const fn from_config(platform: PlatformKind, ui_mode: UiLayoutMode) -> Self {
        if platform.is_mobile() {
            return Self::MobileSinglePanel;
        }
        match ui_mode {
            UiLayoutMode::DesktopExplorer => Self::Explorer,
            UiLayoutMode::DesktopDualPanel => Self::DualPanel,
            UiLayoutMode::MobileSinglePanel => Self::MobileSinglePanel,
        }
    }
}

/// Identifies a pane in Dual Panel mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelId {
    /// Left file panel.
    Left,
    /// Right file panel.
    Right,
}

/// Supported file-list sort keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortField {
    /// Sort by entry name.
    Name,
    /// Sort by byte size.
    Size,
    /// Sort by modification timestamp.
    ModifiedAt,
    /// Sort by file extension.
    Extension,
}

/// Sort direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortOrder {
    /// Ascending order.
    Ascending,
    /// Descending order.
    Descending,
}

/// Directory listing filter criteria.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFilter {
    /// Optional case-insensitive substring match against entry names.
    pub name_contains: Option<String>,
    /// Allowed lowercase extensions (empty means all extensions).
    pub extensions: Vec<String>,
    /// Whether hidden files are included.
    pub include_hidden: bool,
}

/// Lightweight entry returned when listing a directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Optional indexed file ID if known in Atlas Storage.
    pub id: Option<FileId>,
    /// Absolute local path.
    pub path: PathBuf,
    /// Base file or directory name.
    pub name: String,
    /// True for directories.
    pub is_dir: bool,
    /// True for symbolic links.
    pub is_symlink: bool,
    /// Size in bytes (0 for directories).
    pub size_bytes: u64,
    /// Optional lowercase extension.
    pub extension: Option<String>,
    /// Last modification timestamp.
    pub modified_at: Option<DateTime<Utc>>,
}

/// Detailed file attributes for property inspection (spec.md 7.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileProperties {
    /// Basic directory entry metadata.
    pub entry: FileEntry,
    /// Creation timestamp if supported by the OS.
    pub created_at: Option<DateTime<Utc>>,
    /// Whether the entry is read-only.
    pub read_only: bool,
    /// Optional computed content hash (SHA-256 hex).
    pub content_hash: Option<String>,
}

/// Strategy when a copy/move/rename target already exists (spec.md 19.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    /// Fail without modifying the existing file.
    Fail,
    /// Skip conflicting entries.
    Skip,
    /// Auto-rename the incoming entry.
    Rename,
    /// Overwrite only when explicitly selected by the user.
    Overwrite,
}

/// Progress snapshot for cancellable batch file operations (spec.md 2.4 & 7.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchOperationProgress {
    /// Total entries queued.
    pub total_items: u64,
    /// Entries completed.
    pub completed_items: u64,
    /// Bytes transferred so far.
    pub bytes_processed: u64,
}

/// Group of duplicate files sharing the same content hash (spec.md 7.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateGroup {
    /// Shared content hash (e.g. SHA-256 hex).
    pub content_hash: String,
    /// Size of each file in bytes.
    pub size_bytes: u64,
    /// Paths sharing this hash.
    pub paths: Vec<PathBuf>,
}

/// User-bookmarked directory or file (spec.md 7.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavoriteEntry {
    /// Display label.
    pub label: String,
    /// Bookmarked path.
    pub path: PathBuf,
    /// Timestamp added.
    pub added_at: DateTime<Utc>,
}

/// Directory listing and breadcrumb navigation contract.
#[async_trait]
pub trait DirectoryExplorer: Send + Sync {
    /// Lists entries inside `path` with sort and filter options.
    async fn list_directory(
        &self,
        path: &Path,
        sort: SortField,
        order: SortOrder,
        filter: &FileFilter,
    ) -> AtlasResult<Vec<FileEntry>>;

    /// Reads detailed properties for a file or directory.
    async fn inspect_properties(&self, path: &Path) -> AtlasResult<FileProperties>;
}

/// Safe local filesystem mutations contract (spec.md 2.4, 7.3, 17.1).
#[async_trait]
pub trait FileOperations: Send + Sync {
    /// Creates a new directory at `path`.
    async fn create_directory(&self, path: &Path) -> AtlasResult<()>;

    /// Copies a file or directory respecting `conflict`.
    async fn copy_entry(
        &self,
        source: &Path,
        destination: &Path,
        conflict: ConflictPolicy,
    ) -> AtlasResult<PathBuf>;

    /// Moves a file or directory respecting `conflict`.
    async fn move_entry(
        &self,
        source: &Path,
        destination: &Path,
        conflict: ConflictPolicy,
    ) -> AtlasResult<PathBuf>;

    /// Renames a file or directory within its parent folder.
    async fn rename_entry(&self, source: &Path, new_name: &str) -> AtlasResult<PathBuf>;

    /// Deletes an entry (to trash when `use_trash` is true).
    ///
    /// Requires an explicit [`ConsentToken`] (spec.md 2.4).
    async fn delete_entry(
        &self,
        path: &Path,
        use_trash: bool,
        consent: &ConsentToken,
    ) -> AtlasResult<()>;

    /// Computes a deterministic hash for a file.
    async fn compute_hash(&self, path: &Path) -> AtlasResult<String>;
}

/// Dual-panel navigation state controller (desktop only).
#[async_trait]
pub trait DualPanelController: Send + Sync {
    /// Navigates the specified panel to `path`.
    async fn navigate_panel(&self, panel: PanelId, path: &Path) -> AtlasResult<()>;

    /// Copies selected paths from `from` panel into the opposite panel.
    async fn copy_between_panels(
        &self,
        from: PanelId,
        sources: &[PathBuf],
        conflict: ConflictPolicy,
    ) -> AtlasResult<BatchOperationProgress>;
}

/// Validates that a single filename segment contains no path separators, drive prefixes,
/// alternate data stream colons, or traversal components.
pub fn validate_file_name(name: &str) -> AtlasResult<()> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err(AtlasError::Validation(
            "file name must not be empty or relative traversal".to_owned(),
        ));
    }
    if name.contains('/') || name.contains('\\') || name.contains('\0') || name.contains(':') {
        return Err(AtlasError::PathViolation(
            "file name must not contain path separators, colons, or NUL bytes".to_owned(),
        ));
    }
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(std::path::Component::Normal(seg)), None) if seg == std::ffi::OsStr::new(name) => {
            Ok(())
        }
        _ => Err(AtlasError::PathViolation(
            "file name must be a single normal path component".to_owned(),
        )),
    }
}

/// Atlas Files module implementation registered with [`atlas_core::ModuleRegistry`].
#[derive(Debug, Default)]
pub struct FilesModule {
    view_mode: Option<FileViewMode>,
    running: bool,
}

impl FilesModule {
    /// Creates a new uninitialized [`FilesModule`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            view_mode: None,
            running: false,
        }
    }

    /// Returns the resolved platform-safe [`FileViewMode`], if initialized.
    #[must_use]
    pub const fn view_mode(&self) -> Option<FileViewMode> {
        self.view_mode
    }
}

#[async_trait]
impl Module for FilesModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: ModuleId::Files,
            name: "Atlas Files",
            version: env!("CARGO_PKG_VERSION"),
            description: "Local file manager, Explorer, Dual Panel, and safe file operations",
        }
    }

    async fn init(&mut self, ctx: ModuleContext) -> AtlasResult<()> {
        let cfg = ctx.config();
        let mode = FileViewMode::from_config(cfg.platform, cfg.ui_mode);
        self.view_mode = Some(mode);
        self.running = true;
        tracing::info!(?mode, "atlas-files module initialized");
        Ok(())
    }

    async fn shutdown(&mut self) -> AtlasResult<()> {
        self.running = false;
        Ok(())
    }

    fn health_check(&self) -> ModuleHealth {
        if self.running {
            ModuleHealth::Running
        } else {
            ModuleHealth::Stopped
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atlas_core::{AppConfig, AppState};

    use super::*;

    #[test]
    fn mobile_always_resolves_to_single_panel_mode() {
        assert_eq!(
            FileViewMode::from_config(PlatformKind::Android, UiLayoutMode::DesktopDualPanel),
            FileViewMode::MobileSinglePanel
        );
        assert_eq!(
            FileViewMode::from_config(PlatformKind::Windows, UiLayoutMode::DesktopDualPanel),
            FileViewMode::DualPanel
        );
        assert_eq!(
            FileViewMode::from_config(PlatformKind::Linux, UiLayoutMode::DesktopExplorer),
            FileViewMode::Explorer
        );
    }

    #[test]
    fn file_name_validation_rejects_traversal_and_separators() {
        assert!(validate_file_name("report.pdf").is_ok());
        assert!(validate_file_name("").is_err());
        assert!(validate_file_name("   ").is_err());
        assert!(validate_file_name(".").is_err());
        assert!(validate_file_name("..").is_err());
        assert!(validate_file_name("sub/file.txt").is_err());
        assert!(validate_file_name("sub\\file.txt").is_err());
        assert!(validate_file_name("bad\0name").is_err());
        assert!(validate_file_name("C:evil.txt").is_err());
        assert!(validate_file_name("file.txt:stream").is_err());
    }

    #[tokio::test]
    async fn files_module_lifecycle() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(AppConfig::for_data_dir(dir.path())).expect("state");
        state
            .register_module(Box::new(FilesModule::new()))
            .await
            .expect("register");
        let results = state.start().await.expect("start");
        assert!(results[0].1.is_ok());
        assert_eq!(
            state.module_status(&ModuleId::Files).await,
            Some(ModuleHealth::Running)
        );
        state.shutdown(Duration::from_secs(1)).await.expect("stop");
        assert_eq!(
            state.module_status(&ModuleId::Files).await,
            Some(ModuleHealth::Stopped)
        );
    }
}
