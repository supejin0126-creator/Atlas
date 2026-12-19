//! Incremental, resource-bounded indexing pipeline controller with pause/resume/cancel,
//! SQLite persistence, EventBus progress updates, downstream Search/Graph sink hooks,
//! and periodic state verification (spec.md 8.3, 8.4, 8.5, 18.2, 19.2).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use chrono::Utc;
use tokio::sync::{watch, Mutex, Semaphore};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use atlas_core::{
    AtlasError, AtlasEvent, AtlasResult, EventBus, FileChangeKind, FileId, IndexJobId, ModuleId,
};
use atlas_storage::{
    ContentStore, FileRecord, IndexJobRecord, IndexJobStore, MetadataStore, SqliteStorage,
};

use crate::discovery::is_network_path;
use crate::{
    ContentExtractor, FileDiscoverer, IndexJobStatus, IndexProgressSnapshot, IndexingController,
    IndexingPolicy, MetadataExtractor, PipelineStage, WatchEvent,
};

/// Downstream search index hook invoked by the indexing pipeline (wired to Tantivy in Phase 4).
#[async_trait]
pub trait SearchIndexSink: Send + Sync {
    /// Upserts a file's metadata and optional normalized extracted text into the search index.
    async fn index_file(&self, file: &FileRecord, extracted_text: Option<&str>) -> AtlasResult<()>;

    /// Stages a file update without forcing an immediate disk commit during bulk indexing jobs.
    async fn index_file_staged(
        &self,
        file: &FileRecord,
        extracted_text: Option<&str>,
    ) -> AtlasResult<()> {
        self.index_file(file, extracted_text).await
    }

    /// Commits and reloads any staged search updates so they become immediately searchable.
    async fn flush(&self) -> AtlasResult<()> {
        Ok(())
    }

    /// Removes a file from the search index when deleted or missing.
    async fn remove_file(&self, file_id: FileId) -> AtlasResult<()>;
}

/// Downstream knowledge graph hook invoked by the indexing pipeline (wired in Phase 5).
#[async_trait]
pub trait GraphIndexSink: Send + Sync {
    /// Updates or links graph nodes for an indexed file.
    async fn on_file_indexed(&self, file: &FileRecord) -> AtlasResult<()>;

    /// Updates graph state when a file is removed or marked missing.
    async fn on_file_removed(&self, file_id: FileId) -> AtlasResult<()>;
}

/// Outcome of indexing a single filesystem path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexSingleOutcome {
    /// File was newly indexed or re-indexed after modification.
    Indexed(FileId),
    /// File was unchanged (`size_bytes` and `modified_at` matched) and skipped incrementally.
    SkippedUnchanged(FileId),
    /// Path was excluded by policy or non-regular file.
    SkippedExcluded,
    /// Previously indexed file disappeared on disk and was marked missing.
    MarkedMissing(FileId),
}

/// Normalizes extracted document text (CRLF/CR -> LF, trims trailing line whitespace,
/// collapses runs of > 2 consecutive newlines) without modifying the source file.
#[must_use]
pub fn normalize_extracted_text(raw: &str) -> String {
    let lf = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(lf.len());
    let mut consecutive_empty = 0usize;

    for (idx, line) in lf.split('\n').enumerate() {
        let trimmed_end = line.trim_end();
        if trimmed_end.is_empty() {
            consecutive_empty += 1;
            if consecutive_empty <= 1 && idx > 0 {
                out.push('\n');
            }
        } else {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(trimmed_end);
            consecutive_empty = 0;
        }
    }

    out.trim().to_owned()
}

struct ActiveJobState {
    snapshot: IndexProgressSnapshot,
    root_path: PathBuf,
    started_at: chrono::DateTime<Utc>,
    cancel: CancellationToken,
    pause_tx: watch::Sender<bool>,
}

/// Production Phase 3 indexing controller implementing [`IndexingController`].
#[derive(Clone)]
pub struct LocalIndexingController {
    storage: SqliteStorage,
    events: EventBus,
    policy: IndexingPolicy,
    discoverer: Arc<dyn FileDiscoverer>,
    metadata_extractor: Arc<dyn MetadataExtractor>,
    content_extractor: Arc<dyn ContentExtractor>,
    search_sink: Option<Arc<dyn SearchIndexSink>>,
    graph_sink: Option<Arc<dyn GraphIndexSink>>,
    monitored_roots: Arc<RwLock<Vec<PathBuf>>>,
    jobs: Arc<RwLock<HashMap<IndexJobId, ActiveJobState>>>,
    handles: Arc<Mutex<HashMap<IndexJobId, JoinHandle<()>>>>,
}

impl std::fmt::Debug for LocalIndexingController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalIndexingController")
            .field("policy", &self.policy)
            .field("has_search_sink", &self.search_sink.is_some())
            .field("has_graph_sink", &self.graph_sink.is_some())
            .finish()
    }
}

impl LocalIndexingController {
    /// Creates a new indexing controller backed by `storage`, `events`, and pluggable extractors.
    pub fn new(
        storage: SqliteStorage,
        events: EventBus,
        policy: IndexingPolicy,
        discoverer: Arc<dyn FileDiscoverer>,
        metadata_extractor: Arc<dyn MetadataExtractor>,
        content_extractor: Arc<dyn ContentExtractor>,
    ) -> AtlasResult<Self> {
        policy.validate()?;
        Ok(Self {
            storage,
            events,
            policy,
            discoverer,
            metadata_extractor,
            content_extractor,
            search_sink: None,
            graph_sink: None,
            monitored_roots: Arc::new(RwLock::new(Vec::new())),
            jobs: Arc::new(RwLock::new(HashMap::new())),
            handles: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// Attaches an optional downstream search index sink.
    #[must_use]
    pub fn with_search_sink(mut self, sink: Arc<dyn SearchIndexSink>) -> Self {
        self.search_sink = Some(sink);
        self
    }

    /// Attaches an optional downstream knowledge graph sink.
    #[must_use]
    pub fn with_graph_sink(mut self, sink: Arc<dyn GraphIndexSink>) -> Self {
        self.graph_sink = Some(sink);
        self
    }

    /// Registers initial roots to be checked during [`IndexingController::verify_index_state`].
    #[must_use]
    pub fn with_monitored_roots(self, roots: Vec<PathBuf>) -> Self {
        if let Ok(mut guard) = self.monitored_roots.write() {
            for r in roots {
                if !guard.contains(&r) {
                    guard.push(r);
                }
            }
        }
        self
    }

    /// Returns the active [`IndexingPolicy`].
    #[must_use]
    pub fn policy(&self) -> &IndexingPolicy {
        &self.policy
    }

    /// Returns the shared [`EventBus`].
    #[must_use]
    pub fn events(&self) -> &EventBus {
        &self.events
    }

    /// Runs the full single-file pipeline (`Metadata -> Content -> Normalization -> Storage -> Sinks`)
    /// with incremental unchanged-file skipping and single-file error isolation.
    pub async fn index_single_path(&self, path: &Path) -> AtlasResult<IndexSingleOutcome> {
        self.index_single_path_internal(path, false).await
    }

    async fn index_single_path_internal(
        &self,
        path: &Path,
        defer_search_commit: bool,
    ) -> AtlasResult<IndexSingleOutcome> {
        if self.policy.is_excluded(path)
            || (self.policy.skip_network_drives && is_network_path(path))
        {
            return Ok(IndexSingleOutcome::SkippedExcluded);
        }

        let path_buf = path.to_path_buf();
        match tokio::fs::symlink_metadata(&path_buf).await {
            Ok(sym_meta) => {
                if sym_meta.file_type().is_symlink() && !self.policy.follow_symlinks {
                    return Ok(IndexSingleOutcome::SkippedExcluded);
                }
                if sym_meta.is_dir() {
                    return Ok(IndexSingleOutcome::SkippedExcluded);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if let Some(existing) = self.storage.get_file_by_path(&path_buf).await? {
                    self.mark_missing_and_notify(existing.id).await?;
                    return Ok(IndexSingleOutcome::MarkedMissing(existing.id));
                }
                return Ok(IndexSingleOutcome::SkippedExcluded);
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(AtlasError::PermissionDenied(
                    "permission denied inspecting file for indexing".to_owned(),
                ));
            }
            Err(err) => {
                return Err(AtlasError::io("inspecting file symlink metadata", err));
            }
        }

        // Extract filesystem metadata (handling race if file disappeared since symlink_metadata).
        let meta_res = self.metadata_extractor.extract_metadata(&path_buf).await;
        let extracted_meta = match meta_res {
            Ok(meta) => meta,
            Err(AtlasError::NotFound { .. }) => {
                if let Some(existing) = self.storage.get_file_by_path(&path_buf).await? {
                    self.mark_missing_and_notify(existing.id).await?;
                    return Ok(IndexSingleOutcome::MarkedMissing(existing.id));
                }
                return Ok(IndexSingleOutcome::SkippedExcluded);
            }
            Err(err) => return Err(err),
        };

        // Incremental check: skip unchanged files by comparing size_bytes + modified_at.
        let existing = self.storage.get_file_by_path(&extracted_meta.path).await?;
        if let Some(prev) = &existing {
            if !prev.is_missing
                && prev.size_bytes == extracted_meta.size_bytes
                && prev.modified_at == extracted_meta.modified_at
                && prev.indexed_at.is_some()
            {
                return Ok(IndexSingleOutcome::SkippedUnchanged(prev.id));
            }
        }

        let file_id = existing.as_ref().map_or_else(FileId::new, |r| r.id);
        let file_record = FileRecord {
            id: file_id,
            path: extracted_meta.path.clone(),
            name: extracted_meta.name.clone(),
            extension: extracted_meta.extension.clone(),
            size_bytes: extracted_meta.size_bytes,
            content_hash: extracted_meta.content_hash.clone(),
            modified_at: extracted_meta.modified_at,
            indexed_at: Some(Utc::now()),
            is_missing: false,
        };

        // Persist metadata record first (never modifies source file).
        self.storage.upsert_file(&file_record).await?;

        // Extract & normalize content if format supported and within configured size limit.
        let mut extracted_text: Option<String> = None;
        let within_size_limit = file_record.size_bytes <= self.policy.max_file_size_bytes;
        if within_size_limit {
            if let Some(ext) = file_record.extension.as_deref() {
                if self.content_extractor.supports_extension(ext) {
                    match self
                        .content_extractor
                        .extract_content(&file_record.path, self.policy.max_file_size_bytes)
                        .await
                    {
                        Ok(content) => {
                            let normalized = normalize_extracted_text(&content.text);
                            self.storage
                                .put_extracted_text(file_id, &normalized)
                                .await?;
                            extracted_text = Some(normalized);
                        }
                        Err(err) => {
                            // Isolate extraction failure (e.g. binary/invalid UTF-8): metadata stays valid.
                            tracing::warn!(
                                file_id = %file_id,
                                error = %err,
                                "content extraction failed; kept metadata-only record"
                            );
                        }
                    }
                }
            }
        }

        if existing.is_some() && extracted_text.is_none() {
            // Clear stale extracted text if an updated file now exceeds size limits or became binary.
            self.storage.delete_extracted_text(file_id).await?;
        }

        // Notify downstream sinks with failure isolation so a sink error does not lose metadata.
        if let Some(sink) = &self.search_sink {
            let sink_res = if defer_search_commit {
                sink.index_file_staged(&file_record, extracted_text.as_deref())
                    .await
            } else {
                sink.index_file(&file_record, extracted_text.as_deref())
                    .await
            };
            if let Err(err) = sink_res {
                tracing::warn!(
                    file_id = %file_id,
                    error = %err,
                    "downstream search index sink failed"
                );
            }
        }
        if let Some(sink) = &self.graph_sink {
            if let Err(err) = sink.on_file_indexed(&file_record).await {
                tracing::warn!(
                    file_id = %file_id,
                    error = %err,
                    "downstream graph index sink failed"
                );
            }
        }

        Ok(IndexSingleOutcome::Indexed(file_id))
    }

    /// Processes a filesystem [`WatchEvent`] incrementally and emits [`AtlasEvent::FileChanged`].
    pub async fn handle_watch_event(&self, event: &WatchEvent) -> AtlasResult<()> {
        match event.kind {
            FileChangeKind::Created | FileChangeKind::Modified => {
                if let IndexSingleOutcome::Indexed(file_id) =
                    self.index_single_path(&event.path).await?
                {
                    self.events.publish(
                        ModuleId::Indexer,
                        AtlasEvent::FileChanged {
                            file_id,
                            change: event.kind,
                        },
                    );
                }
            }
            FileChangeKind::Deleted => {
                if let Some(existing) = self.storage.get_file_by_path(&event.path).await? {
                    self.mark_missing_and_notify(existing.id).await?;
                    self.events.publish(
                        ModuleId::Indexer,
                        AtlasEvent::FileChanged {
                            file_id: existing.id,
                            change: FileChangeKind::Deleted,
                        },
                    );
                }
            }
            FileChangeKind::Moved | FileChangeKind::Renamed => {
                // If previous path was known, mark it missing (unless overwritten by new path).
                if let Some(prev_path) = &event.previous_path {
                    if prev_path != &event.path {
                        if let Some(prev) = self.storage.get_file_by_path(prev_path).await? {
                            self.mark_missing_and_notify(prev.id).await?;
                        }
                    }
                }
                if let IndexSingleOutcome::Indexed(file_id) =
                    self.index_single_path(&event.path).await?
                {
                    self.events.publish(
                        ModuleId::Indexer,
                        AtlasEvent::FileChanged {
                            file_id,
                            change: event.kind,
                        },
                    );
                }
            }
        }
        Ok(())
    }

    /// Awaits completion of a background indexing job and returns its final snapshot.
    pub async fn wait_for_job(
        &self,
        job_id: IndexJobId,
    ) -> AtlasResult<Option<IndexProgressSnapshot>> {
        let handle = {
            let mut handles = self.handles.lock().await;
            handles.remove(&job_id)
        };
        if let Some(h) = handle {
            let _ = h.await;
        }
        self.job_progress(job_id).await
    }

    async fn mark_missing_and_notify(&self, file_id: FileId) -> AtlasResult<()> {
        self.storage.mark_file_missing(file_id).await?;
        self.storage.delete_extracted_text(file_id).await?;
        if let Some(sink) = &self.search_sink {
            if let Err(err) = sink.remove_file(file_id).await {
                tracing::warn!(file_id = %file_id, error = %err, "search sink remove failed");
            }
        }
        if let Some(sink) = &self.graph_sink {
            if let Err(err) = sink.on_file_removed(file_id).await {
                tracing::warn!(file_id = %file_id, error = %err, "graph sink remove failed");
            }
        }
        Ok(())
    }

    fn update_job_snapshot(
        &self,
        job_id: IndexJobId,
        f: impl FnOnce(&mut IndexProgressSnapshot),
    ) -> Option<IndexProgressSnapshot> {
        let mut guard = self.jobs.write().ok()?;
        let state = guard.get_mut(&job_id)?;
        f(&mut state.snapshot);
        Some(state.snapshot.clone())
    }

    async fn persist_job_record(&self, job_id: IndexJobId, finished: bool) {
        let maybe_record = self.jobs.read().ok().and_then(|guard| {
            guard.get(&job_id).map(|st| IndexJobRecord {
                id: job_id,
                root_path: st.root_path.clone(),
                status: job_status_to_slug(st.snapshot.status).to_owned(),
                processed_items: st.snapshot.processed,
                failed_items: st.snapshot.failed,
                started_at: st.started_at,
                finished_at: finished.then(Utc::now),
            })
        });
        if let Some(rec) = maybe_record {
            if let Err(err) = self.storage.upsert_index_job(&rec).await {
                tracing::warn!(job_id = %job_id, error = %err, "failed to persist IndexJobRecord");
            }
        }
    }
}

#[async_trait]
impl IndexingController for LocalIndexingController {
    async fn start_job(&self, roots: Vec<PathBuf>) -> AtlasResult<IndexJobId> {
        if roots.is_empty() {
            return Err(AtlasError::Validation(
                "start_job requires at least one root path".to_owned(),
            ));
        }

        // Track monitored roots for periodic `verify_index_state` reconciliation.
        if let Ok(mut guard) = self.monitored_roots.write() {
            for r in &roots {
                if !guard.contains(r) {
                    guard.push(r.clone());
                }
            }
        }

        let job_id = IndexJobId::new();
        let started_at = Utc::now();
        let primary_root = roots[0].clone();
        let cancel = CancellationToken::new();
        let (pause_tx, mut pause_rx) = watch::channel(false);

        let initial_snapshot = IndexProgressSnapshot {
            job_id,
            status: IndexJobStatus::Running,
            stage: PipelineStage::Discovery,
            processed: 0,
            total: None,
            failed: 0,
        };

        {
            let mut guard = self
                .jobs
                .write()
                .map_err(|_| AtlasError::Internal("indexer job map lock poisoned".to_owned()))?;
            guard.insert(
                job_id,
                ActiveJobState {
                    snapshot: initial_snapshot,
                    root_path: primary_root.clone(),
                    started_at,
                    cancel: cancel.clone(),
                    pause_tx,
                },
            );
        }

        if let Err(err) = self
            .storage
            .upsert_index_job(&IndexJobRecord {
                id: job_id,
                root_path: primary_root,
                status: "running".to_owned(),
                processed_items: 0,
                failed_items: 0,
                started_at,
                finished_at: None,
            })
            .await
        {
            if let Ok(mut guard) = self.jobs.write() {
                guard.remove(&job_id);
            }
            return Err(err);
        }

        let controller = self.clone();
        let mut handles = self.handles.lock().await;
        let handle = tokio::spawn(async move {
            // Stage 1: Discovery (cancellable)
            let discovered_res = tokio::select! {
                () = cancel.cancelled() => Err(AtlasError::Cancelled("indexing job cancelled during discovery".to_owned())),
                res = controller.discoverer.discover(&roots, &controller.policy) => res,
            };
            let discovered = match discovered_res {
                Ok(files) => files,
                Err(AtlasError::Cancelled(_)) => {
                    controller.update_job_snapshot(job_id, |s| {
                        s.status = IndexJobStatus::Cancelled;
                    });
                    controller.persist_job_record(job_id, true).await;
                    return;
                }
                Err(err) => {
                    tracing::error!(job_id = %job_id, error = %err, "indexing discovery failed");
                    controller.update_job_snapshot(job_id, |s| {
                        s.status = IndexJobStatus::Failed;
                    });
                    controller.persist_job_record(job_id, true).await;
                    return;
                }
            };

            let total = discovered.len() as u64;
            controller.update_job_snapshot(job_id, |s| {
                s.stage = PipelineStage::MetadataExtraction;
                s.total = Some(total);
            });
            controller.events.publish(
                ModuleId::Indexer,
                AtlasEvent::IndexProgress {
                    job_id,
                    processed: 0,
                    total: Some(total),
                },
            );

            // Stage 2..7: Concurrency-bounded incremental file processing with pause & cancel.
            let semaphore = Arc::new(Semaphore::new(controller.policy.max_concurrency.max(1)));
            let mut worker_handles: Vec<JoinHandle<(bool, bool)>> = Vec::new();
            let mut was_cancelled = false;

            for file_path in discovered {
                // Cooperative pause gate while respecting cancellation.
                if *pause_rx.borrow() {
                    let wait_res = tokio::select! {
                        () = cancel.cancelled() => Err(()),
                        res = pause_rx.wait_for(|paused| !*paused) => res.map(|_| ()).map_err(|_| ()),
                    };
                    if wait_res.is_err() {
                        was_cancelled = true;
                        break;
                    }
                }

                if cancel.is_cancelled() {
                    was_cancelled = true;
                    break;
                }

                let permit = tokio::select! {
                    () = cancel.cancelled() => {
                        was_cancelled = true;
                        break;
                    }
                    acquired = Arc::clone(&semaphore).acquire_owned() => {
                        match acquired {
                            Ok(p) => p,
                            Err(_) => {
                                was_cancelled = true;
                                break;
                            }
                        }
                    }
                };

                let worker_ctrl = controller.clone();
                let worker_cancel = cancel.clone();
                let jh = tokio::spawn(async move {
                    let _permit = permit;
                    if worker_cancel.is_cancelled() {
                        return (false, false);
                    }
                    match worker_ctrl
                        .index_single_path_internal(&file_path, true)
                        .await
                    {
                        Ok(IndexSingleOutcome::Indexed(_))
                        | Ok(IndexSingleOutcome::SkippedUnchanged(_))
                        | Ok(IndexSingleOutcome::SkippedExcluded)
                        | Ok(IndexSingleOutcome::MarkedMissing(_)) => {
                            let snap = worker_ctrl.update_job_snapshot(job_id, |s| {
                                s.stage = PipelineStage::ContentExtraction;
                                s.processed += 1;
                            });
                            if let Some(s) = snap {
                                worker_ctrl.events.publish(
                                    ModuleId::Indexer,
                                    AtlasEvent::IndexProgress {
                                        job_id,
                                        processed: s.processed,
                                        total: s.total,
                                    },
                                );
                            }
                            (true, false)
                        }
                        Err(err) => {
                            tracing::warn!(
                                job_id = %job_id,
                                error = %err,
                                "isolated single-file indexing failure"
                            );
                            worker_ctrl.update_job_snapshot(job_id, |s| {
                                s.processed += 1;
                                s.failed += 1;
                            });
                            (false, true)
                        }
                    }
                });
                worker_handles.push(jh);
            }

            // Wait for in-flight file tasks to wind down cleanly, isolating any worker panics.
            for jh in worker_handles {
                if let Err(join_err) = jh.await {
                    tracing::error!(
                        job_id = %job_id,
                        error = %join_err,
                        "isolated panic in indexing worker task"
                    );
                    controller.update_job_snapshot(job_id, |s| {
                        s.processed += 1;
                        s.failed += 1;
                    });
                }
            }

            // Flush staged search mutations once per batch job for high-throughput indexing (spec.md 18.2).
            if let Some(sink) = &controller.search_sink {
                if let Err(err) = sink.flush().await {
                    tracing::warn!(
                        job_id = %job_id,
                        error = %err,
                        "search sink flush failed after indexing job"
                    );
                }
            }

            let final_status = if was_cancelled || cancel.is_cancelled() {
                IndexJobStatus::Cancelled
            } else {
                IndexJobStatus::Completed
            };

            let final_snap = controller.update_job_snapshot(job_id, |s| {
                s.status = final_status;
                if final_status == IndexJobStatus::Completed {
                    s.stage = PipelineStage::KnowledgeGraph;
                }
            });
            controller.persist_job_record(job_id, true).await;

            if let Some(s) = final_snap {
                controller.events.publish(
                    ModuleId::Indexer,
                    AtlasEvent::IndexCompleted {
                        job_id,
                        indexed_count: s.processed.saturating_sub(s.failed),
                        failed_count: s.failed,
                    },
                );
            }

            let mut guard = controller.handles.lock().await;
            guard.remove(&job_id);
        });

        handles.insert(job_id, handle);
        drop(handles);

        Ok(job_id)
    }

    async fn pause_job(&self, job_id: IndexJobId) -> AtlasResult<()> {
        {
            let mut guard = self
                .jobs
                .write()
                .map_err(|_| AtlasError::Internal("indexer job map lock poisoned".to_owned()))?;
            let state = guard.get_mut(&job_id).ok_or_else(|| AtlasError::NotFound {
                entity: "IndexJob".to_owned(),
                id: job_id.to_string(),
            })?;
            if matches!(
                state.snapshot.status,
                IndexJobStatus::Completed | IndexJobStatus::Cancelled | IndexJobStatus::Failed
            ) {
                return Err(AtlasError::Validation(
                    "cannot pause a finished indexing job".to_owned(),
                ));
            }
            let _ = state.pause_tx.send(true);
            state.snapshot.status = IndexJobStatus::Paused;
        }
        self.persist_job_record(job_id, false).await;
        Ok(())
    }

    async fn resume_job(&self, job_id: IndexJobId) -> AtlasResult<()> {
        {
            let mut guard = self
                .jobs
                .write()
                .map_err(|_| AtlasError::Internal("indexer job map lock poisoned".to_owned()))?;
            let state = guard.get_mut(&job_id).ok_or_else(|| AtlasError::NotFound {
                entity: "IndexJob".to_owned(),
                id: job_id.to_string(),
            })?;
            if state.snapshot.status != IndexJobStatus::Paused {
                return Err(AtlasError::Validation(
                    "only a paused indexing job can be resumed".to_owned(),
                ));
            }
            let _ = state.pause_tx.send(false);
            state.snapshot.status = IndexJobStatus::Running;
        }
        self.persist_job_record(job_id, false).await;
        Ok(())
    }

    async fn cancel_job(&self, job_id: IndexJobId) -> AtlasResult<()> {
        {
            let mut guard = self
                .jobs
                .write()
                .map_err(|_| AtlasError::Internal("indexer job map lock poisoned".to_owned()))?;
            let state = guard.get_mut(&job_id).ok_or_else(|| AtlasError::NotFound {
                entity: "IndexJob".to_owned(),
                id: job_id.to_string(),
            })?;
            state.cancel.cancel();
            let _ = state.pause_tx.send(false);
            state.snapshot.status = IndexJobStatus::Cancelled;
        }
        self.persist_job_record(job_id, true).await;
        Ok(())
    }

    async fn job_progress(&self, job_id: IndexJobId) -> AtlasResult<Option<IndexProgressSnapshot>> {
        if let Ok(guard) = self.jobs.read() {
            if let Some(st) = guard.get(&job_id) {
                return Ok(Some(st.snapshot.clone()));
            }
        }
        // Fallback to persisted IndexJobStore record (e.g. after app restart).
        if let Some(rec) = self.storage.get_index_job(job_id).await? {
            return Ok(Some(IndexProgressSnapshot {
                job_id: rec.id,
                status: slug_to_job_status(&rec.status),
                stage: PipelineStage::KnowledgeGraph,
                processed: rec.processed_items,
                total: None,
                failed: rec.failed_items,
            }));
        }
        Ok(None)
    }

    async fn verify_index_state(&self) -> AtlasResult<u64> {
        let mut reconciled: u64 = 0;

        // 1. Check all currently stored non-missing files for deletion on disk.
        let stored_files = self.storage.list_files(false).await?;
        let mut stored_paths: HashSet<PathBuf> = HashSet::with_capacity(stored_files.len());

        for file in stored_files {
            match tokio::fs::try_exists(&file.path).await {
                Ok(false) => {
                    self.mark_missing_and_notify(file.id).await?;
                    self.events.publish(
                        ModuleId::Indexer,
                        AtlasEvent::FileChanged {
                            file_id: file.id,
                            change: FileChangeKind::Deleted,
                        },
                    );
                    reconciled += 1;
                }
                Ok(true) => {
                    stored_paths.insert(file.path);
                }
                Err(err) => {
                    // Do not treat transient/permission errors as file deletion.
                    tracing::warn!(
                        file_id = %file.id,
                        error = %err,
                        "could not verify file existence during verify_index_state; skipping"
                    );
                    stored_paths.insert(file.path);
                }
            }
        }

        // 2. Re-discover monitored roots to catch newly created or modified files missed by watcher.
        let roots = self
            .monitored_roots
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        if !roots.is_empty() {
            let discovered = self.discoverer.discover(&roots, &self.policy).await?;
            for path in discovered {
                match self.index_single_path(&path).await {
                    Ok(IndexSingleOutcome::Indexed(file_id)) => {
                        let change = if stored_paths.contains(&path) {
                            FileChangeKind::Modified
                        } else {
                            FileChangeKind::Created
                        };
                        self.events.publish(
                            ModuleId::Indexer,
                            AtlasEvent::FileChanged { file_id, change },
                        );
                        reconciled += 1;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "isolated file error during verify_index_state"
                        );
                    }
                }
            }
        }

        Ok(reconciled)
    }
}

const fn job_status_to_slug(status: IndexJobStatus) -> &'static str {
    match status {
        IndexJobStatus::Pending => "pending",
        IndexJobStatus::Running => "running",
        IndexJobStatus::Paused => "paused",
        IndexJobStatus::Completed => "completed",
        IndexJobStatus::Cancelled => "cancelled",
        IndexJobStatus::Failed => "failed",
    }
}

fn slug_to_job_status(slug: &str) -> IndexJobStatus {
    match slug {
        "pending" => IndexJobStatus::Pending,
        "running" => IndexJobStatus::Running,
        "paused" => IndexJobStatus::Paused,
        "completed" => IndexJobStatus::Completed,
        "cancelled" => IndexJobStatus::Cancelled,
        _ => IndexJobStatus::Failed,
    }
}
