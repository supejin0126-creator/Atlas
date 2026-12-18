//! Atlas Indexer — file discovery, filesystem watch events, metadata/content
//! extraction, and resource-bounded indexing pipeline contracts (spec.md Section 8).

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use atlas_core::{
    AtlasError, AtlasResult, FileChangeKind, IndexJobId, Module, ModuleContext, ModuleDescriptor,
    ModuleHealth, ModuleId, PlatformKind,
};

pub mod discovery;
pub mod extractors;
pub mod pipeline;
pub mod watcher;

pub use discovery::{default_protected_os_exclusions, is_network_path, LocalFileDiscoverer};
pub use extractors::{ContentExtractorRegistry, LocalMetadataExtractor, PlainTextContentExtractor};
pub use pipeline::{
    normalize_extracted_text, GraphIndexSink, IndexSingleOutcome, LocalIndexingController,
    SearchIndexSink,
};
pub use watcher::{map_notify_event, FilesystemWatcher};

/// Platform-appropriate indexing scope (spec.md 8.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexingScope {
    /// Windows/Linux: accessible disks minus protected OS/excluded/cyclic paths.
    DesktopFullDisk,
    /// Android: strictly OS-permitted and user-selected directories only.
    AndroidUserScoped,
}

impl IndexingScope {
    /// Selects the required default indexing scope for a target platform.
    #[must_use]
    pub const fn default_for(platform: PlatformKind) -> Self {
        match platform {
            PlatformKind::Windows | PlatformKind::Linux => Self::DesktopFullDisk,
            PlatformKind::Android => Self::AndroidUserScoped,
        }
    }
}

/// Ordered stages of the Atlas indexing pipeline (spec.md 8.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PipelineStage {
    /// Discovering filesystem entries.
    Discovery,
    /// Checking OS read permissions and exclusion rules.
    PermissionCheck,
    /// Extracting filename, size, timestamps, and hashes.
    MetadataExtraction,
    /// Extracting text from supported formats.
    ContentExtraction,
    /// Normalizing extracted text and metadata.
    Normalization,
    /// Updating the Tantivy search index.
    SearchIndex,
    /// Updating knowledge graph nodes and auto-links.
    KnowledgeGraph,
}

/// Execution state of an indexing job (spec.md 8.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexJobStatus {
    /// Queued but not started.
    Pending,
    /// Actively processing files.
    Running,
    /// Temporarily paused by user or resource monitor.
    Paused,
    /// Finished processing all discovered files.
    Completed,
    /// Cancelled before completion.
    Cancelled,
    /// Terminated with an error.
    Failed,
}

/// Safety and resource policy governing an indexing run (spec.md 8.2 & 8.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexingPolicy {
    /// Platform indexing scope.
    pub scope: IndexingScope,
    /// Paths explicitly excluded from discovery.
    pub excluded_paths: Vec<PathBuf>,
    /// Whether symbolic links are followed (default `false` to prevent cycles).
    pub follow_symlinks: bool,
    /// Whether network drives are skipped by policy (default `true`).
    pub skip_network_drives: bool,
    /// Maximum file size eligible for content extraction (bytes).
    pub max_file_size_bytes: u64,
    /// Maximum concurrent extraction workers.
    pub max_concurrency: usize,
}

impl IndexingPolicy {
    /// Validates policy invariants before running a job.
    pub fn validate(&self) -> AtlasResult<()> {
        if self.max_concurrency == 0 {
            return Err(AtlasError::Validation(
                "indexing max_concurrency must be >= 1".to_owned(),
            ));
        }
        if self.max_file_size_bytes == 0 {
            return Err(AtlasError::Validation(
                "indexing max_file_size_bytes must be >= 1".to_owned(),
            ));
        }
        Ok(())
    }

    /// Returns true if `candidate` falls under an excluded prefix.
    #[must_use]
    pub fn is_excluded(&self, candidate: &Path) -> bool {
        self.excluded_paths
            .iter()
            .any(|excluded| candidate.starts_with(excluded))
    }
}

/// Filesystem change notification emitted by a watcher (spec.md 8.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchEvent {
    /// Changed path.
    pub path: PathBuf,
    /// Previous path for move/rename events.
    pub previous_path: Option<PathBuf>,
    /// Classification of change.
    pub kind: FileChangeKind,
    /// Detection timestamp.
    pub observed_at: DateTime<Utc>,
}

/// Progress snapshot reported for an indexing job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexProgressSnapshot {
    /// Indexing job ID.
    pub job_id: IndexJobId,
    /// Current status.
    pub status: IndexJobStatus,
    /// Current pipeline stage.
    pub stage: PipelineStage,
    /// Processed entries count.
    pub processed: u64,
    /// Total discovered entries, if known.
    pub total: Option<u64>,
    /// Failed entries count (isolated without touching source files).
    pub failed: u64,
}

/// Extracted filesystem metadata for a discovered file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedMetadata {
    /// Absolute local path.
    pub path: PathBuf,
    /// File name.
    pub name: String,
    /// Lowercase extension without leading dot.
    pub extension: Option<String>,
    /// Byte size.
    pub size_bytes: u64,
    /// Optional content hash.
    pub content_hash: Option<String>,
    /// Last modification time.
    pub modified_at: Option<DateTime<Utc>>,
}

/// Extracted text content from a supported file format (spec.md 7.4 & 8.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedContent {
    /// Detected MIME or format label.
    pub format: String,
    /// Normalized plain text extracted for indexing.
    pub text: String,
    /// True if content was truncated to respect size limits.
    pub truncated: bool,
}

/// File discovery contract.
#[async_trait]
pub trait FileDiscoverer: Send + Sync {
    /// Discovers eligible file paths under `roots` according to `policy`.
    async fn discover(
        &self,
        roots: &[PathBuf],
        policy: &IndexingPolicy,
    ) -> AtlasResult<Vec<PathBuf>>;
}

/// Metadata extraction contract.
#[async_trait]
pub trait MetadataExtractor: Send + Sync {
    /// Extracts filesystem metadata without modifying the source file.
    async fn extract_metadata(&self, path: &Path) -> AtlasResult<ExtractedMetadata>;
}

/// Content extraction contract for supported file formats.
#[async_trait]
pub trait ContentExtractor: Send + Sync {
    /// Returns true if this extractor supports the given lowercase extension.
    fn supports_extension(&self, extension: &str) -> bool;

    /// Extracts normalized text up to `max_bytes` without modifying the source file.
    async fn extract_content(&self, path: &Path, max_bytes: u64) -> AtlasResult<ExtractedContent>;
}

/// Indexing lifecycle controller supporting pause, resume, cancel, and periodic verification.
#[async_trait]
pub trait IndexingController: Send + Sync {
    /// Starts an indexing job over `roots`.
    async fn start_job(&self, roots: Vec<PathBuf>) -> AtlasResult<IndexJobId>;

    /// Pauses a running indexing job.
    async fn pause_job(&self, job_id: IndexJobId) -> AtlasResult<()>;

    /// Resumes a paused indexing job.
    async fn resume_job(&self, job_id: IndexJobId) -> AtlasResult<()>;

    /// Cancels an active or paused indexing job.
    async fn cancel_job(&self, job_id: IndexJobId) -> AtlasResult<()>;

    /// Retrieves progress for a job.
    async fn job_progress(&self, job_id: IndexJobId) -> AtlasResult<Option<IndexProgressSnapshot>>;

    /// Runs periodic state verification to catch missed filesystem watch events (spec.md 8.4).
    async fn verify_index_state(&self) -> AtlasResult<u64>;
}

/// Atlas Indexer module implementation registered with [`atlas_core::ModuleRegistry`].
#[derive(Debug, Default)]
pub struct IndexerModule {
    policy: Option<IndexingPolicy>,
    running: bool,
}

impl IndexerModule {
    /// Creates a new uninitialized [`IndexerModule`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            policy: None,
            running: false,
        }
    }

    /// Returns the active indexing policy once initialized.
    #[must_use]
    pub fn policy(&self) -> Option<&IndexingPolicy> {
        self.policy.as_ref()
    }
}

#[async_trait]
impl Module for IndexerModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: ModuleId::Indexer,
            name: "Atlas Indexer",
            version: env!("CARGO_PKG_VERSION"),
            description: "File discovery, watcher, metadata and content extraction pipeline",
        }
    }

    async fn init(&mut self, ctx: ModuleContext) -> AtlasResult<()> {
        let cfg = ctx.config();
        let policy = IndexingPolicy {
            scope: IndexingScope::default_for(cfg.platform),
            excluded_paths: cfg.excluded_paths.clone(),
            follow_symlinks: false,
            skip_network_drives: true,
            max_file_size_bytes: cfg.resource_limits.max_file_size_bytes,
            max_concurrency: cfg.resource_limits.max_concurrent_tasks,
        };
        policy.validate()?;
        self.policy = Some(policy);
        self.running = true;
        tracing::info!(scope = ?IndexingScope::default_for(cfg.platform), "atlas-indexer module initialized");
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
    fn indexing_scope_and_exclusion_policy_behave_safely() {
        assert_eq!(
            IndexingScope::default_for(PlatformKind::Android),
            IndexingScope::AndroidUserScoped
        );
        assert_eq!(
            IndexingScope::default_for(PlatformKind::Linux),
            IndexingScope::DesktopFullDisk
        );

        let policy = IndexingPolicy {
            scope: IndexingScope::DesktopFullDisk,
            excluded_paths: vec![PathBuf::from("/private"), PathBuf::from("C:\\Windows")],
            follow_symlinks: false,
            skip_network_drives: true,
            max_file_size_bytes: 1024 * 1024,
            max_concurrency: 2,
        };
        assert!(policy.validate().is_ok());
        assert!(policy.is_excluded(Path::new("/private/secret.txt")));
        assert!(!policy.is_excluded(Path::new("/public/readme.md")));

        let invalid = IndexingPolicy {
            max_concurrency: 0,
            ..policy
        };
        assert!(invalid.validate().is_err());
    }

    #[tokio::test]
    async fn indexer_module_lifecycle() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(AppConfig::for_data_dir(dir.path())).expect("state");
        state
            .register_module(Box::new(IndexerModule::new()))
            .await
            .expect("register");
        let results = state.start().await.expect("start");
        assert!(results[0].1.is_ok());
        assert_eq!(
            state.module_status(&ModuleId::Indexer).await,
            Some(ModuleHealth::Running)
        );
        state.shutdown(Duration::from_secs(1)).await.expect("stop");
        assert_eq!(
            state.module_status(&ModuleId::Indexer).await,
            Some(ModuleHealth::Stopped)
        );
    }

    #[tokio::test]
    async fn single_path_skips_network_dirs_symlinks_and_clears_stale_extracted_text() {
        use std::sync::Arc;

        use atlas_core::EventBus;
        use atlas_storage::{ContentStore, MetadataStore, SqliteStorage, StorageBackend};

        let dir = tempfile::tempdir().expect("tempdir");
        let storage = SqliteStorage::open_in_memory().expect("sqlite");
        storage.initialize().await.expect("init");

        let policy = IndexingPolicy {
            scope: IndexingScope::DesktopFullDisk,
            excluded_paths: vec![],
            follow_symlinks: false,
            skip_network_drives: true,
            max_file_size_bytes: 64,
            max_concurrency: 2,
        };

        let controller = LocalIndexingController::new(
            storage.clone(),
            EventBus::new(16),
            policy,
            Arc::new(LocalFileDiscoverer::new().with_default_os_exclusions(false)),
            Arc::new(LocalMetadataExtractor::new()),
            Arc::new(ContentExtractorRegistry::with_defaults()),
        )
        .expect("controller");

        // 1. Network paths and directories are skipped cleanly
        assert_eq!(
            controller
                .index_single_path(Path::new(r"\\server\share\secret.txt"))
                .await
                .expect("network unc"),
            IndexSingleOutcome::SkippedExcluded
        );
        assert_eq!(
            controller
                .index_single_path(Path::new("/mnt/smb/secret.txt"))
                .await
                .expect("network smb"),
            IndexSingleOutcome::SkippedExcluded
        );
        assert_eq!(
            controller
                .index_single_path(dir.path())
                .await
                .expect("directory"),
            IndexSingleOutcome::SkippedExcluded
        );

        // 2. Symlink is skipped when follow_symlinks == false (when OS allows creating symlinks)
        let outside = tempfile::tempdir().expect("outside tempdir");
        let outside_file = outside.path().join("outside.txt");
        tokio::fs::write(&outside_file, b"outside secret")
            .await
            .expect("write outside");
        let sym_path = dir.path().join("link.txt");
        #[cfg(unix)]
        let sym_res = std::os::unix::fs::symlink(&outside_file, &sym_path);
        #[cfg(windows)]
        let sym_res = std::os::windows::fs::symlink_file(&outside_file, &sym_path);
        if sym_res.is_ok() {
            assert_eq!(
                controller
                    .index_single_path(&sym_path)
                    .await
                    .expect("symlink"),
                IndexSingleOutcome::SkippedExcluded
            );
            assert!(storage
                .get_file_by_path(&sym_path)
                .await
                .expect("query")
                .is_none());
        }

        // 3. Stale extracted_contents cleared when file grows past max_file_size_bytes or turns binary
        let doc = dir.path().join("mutable.txt");
        tokio::fs::write(&doc, b"hello atlas").await.expect("write");
        let file_id = match controller
            .index_single_path(&doc)
            .await
            .expect("index initial")
        {
            IndexSingleOutcome::Indexed(id) => id,
            other => panic!("expected Indexed, got {other:?}"),
        };
        assert_eq!(
            storage
                .get_extracted_text(file_id)
                .await
                .expect("get text")
                .as_deref(),
            Some("hello atlas")
        );

        // Grow beyond max_file_size_bytes (64 bytes) -> metadata updates, stale text cleared
        tokio::fs::write(&doc, vec![b'a'; 128])
            .await
            .expect("write oversized");
        let outcome = controller
            .index_single_path(&doc)
            .await
            .expect("reindex oversized");
        assert_eq!(outcome, IndexSingleOutcome::Indexed(file_id));
        assert!(storage
            .get_extracted_text(file_id)
            .await
            .expect("get text after oversize")
            .is_none());

        // Restore small valid text, then overwrite with binary/NUL bytes -> stale text cleared again
        tokio::fs::write(&doc, b"small valid text")
            .await
            .expect("write small");
        controller
            .index_single_path(&doc)
            .await
            .expect("reindex small");
        assert!(storage
            .get_extracted_text(file_id)
            .await
            .expect("get small")
            .is_some());

        tokio::fs::write(&doc, b"\x00\x01\x02\x03binary")
            .await
            .expect("write binary");
        controller
            .index_single_path(&doc)
            .await
            .expect("reindex binary");
        assert!(storage
            .get_extracted_text(file_id)
            .await
            .expect("get text after binary")
            .is_none());
    }
}
