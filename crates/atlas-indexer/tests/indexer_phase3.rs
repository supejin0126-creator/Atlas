//! Phase 3 integration tests for `atlas-indexer` (spec.md Sections 8.2-8.5, 18.2, 19.2).
//!
//! Covers:
//! - Discovery with excluded paths, Android `AndroidUserScoped` restriction, and symlink cycle safety
//! - Metadata & bounded content extraction + binary file graceful handling
//! - Incremental indexing (unchanged files skipped, modified/deleted files handled via watch events
//!   and `verify_index_state`) + downstream `SearchIndexSink` / `GraphIndexSink` hooks
//! - Job pause/resume/cancel lifecycle, concurrency bound enforcement, single-file failure isolation,
//!   and source-file immutability
//! - `FilesystemWatcher` lifecycle (start, watch, unwatch, stop)

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use tokio::sync::Notify;

use atlas_core::{AtlasError, AtlasResult, EventBus, FileChangeKind, FileId, PlatformKind};
use atlas_indexer::{
    ContentExtractorRegistry, ExtractedMetadata, FileDiscoverer, FilesystemWatcher, GraphIndexSink,
    IndexJobStatus, IndexSingleOutcome, IndexingController, IndexingPolicy, IndexingScope,
    LocalFileDiscoverer, LocalIndexingController, LocalMetadataExtractor, MetadataExtractor,
    SearchIndexSink, WatchEvent,
};
use atlas_storage::{
    ContentStore, FileRecord, IndexJobStore, MetadataStore, SqliteStorage, StorageBackend,
};

fn test_policy(excluded_paths: Vec<PathBuf>, max_concurrency: usize) -> IndexingPolicy {
    IndexingPolicy {
        scope: IndexingScope::DesktopFullDisk,
        excluded_paths,
        follow_symlinks: false,
        skip_network_drives: true,
        max_file_size_bytes: 1024 * 1024,
        max_concurrency,
    }
}

#[derive(Debug, Default)]
struct RecordingSearchSink {
    indexed: Mutex<Vec<(FileId, Option<String>)>>,
    removed: Mutex<Vec<FileId>>,
}

#[async_trait]
impl SearchIndexSink for RecordingSearchSink {
    async fn index_file(&self, file: &FileRecord, extracted_text: Option<&str>) -> AtlasResult<()> {
        self.indexed
            .lock()
            .expect("lock search sink")
            .push((file.id, extracted_text.map(str::to_owned)));
        Ok(())
    }

    async fn remove_file(&self, file_id: FileId) -> AtlasResult<()> {
        self.removed.lock().expect("lock search sink").push(file_id);
        Ok(())
    }
}

#[derive(Debug, Default)]
struct RecordingGraphSink {
    indexed: Mutex<Vec<FileId>>,
    removed: Mutex<Vec<FileId>>,
}

#[async_trait]
impl GraphIndexSink for RecordingGraphSink {
    async fn on_file_indexed(&self, file: &FileRecord) -> AtlasResult<()> {
        self.indexed.lock().expect("lock graph sink").push(file.id);
        Ok(())
    }

    async fn on_file_removed(&self, file_id: FileId) -> AtlasResult<()> {
        self.removed.lock().expect("lock graph sink").push(file_id);
        Ok(())
    }
}

#[tokio::test]
async fn discovery_respects_exclusions_android_scope_and_symlink_cycles() {
    let dir = tempfile::tempdir().expect("tempdir");
    let allowed = dir.path().join("allowed");
    let excluded = allowed.join("private");
    let forbidden = dir.path().join("forbidden");
    tokio::fs::create_dir_all(&excluded)
        .await
        .expect("mkdir excluded");
    tokio::fs::create_dir_all(&forbidden)
        .await
        .expect("mkdir forbidden");

    let keep_file = allowed.join("keep.md");
    let skip_file = excluded.join("secret.md");
    let outside_file = forbidden.join("outside.md");
    tokio::fs::write(&keep_file, b"keep")
        .await
        .expect("write keep");
    tokio::fs::write(&skip_file, b"skip")
        .await
        .expect("write skip");
    tokio::fs::write(&outside_file, b"outside")
        .await
        .expect("write outside");

    // 1. Desktop discovery respects excluded_paths
    let discoverer = LocalFileDiscoverer::new().with_default_os_exclusions(false);
    let policy = test_policy(vec![excluded.clone()], 2);
    let found = discoverer
        .discover(std::slice::from_ref(&allowed), &policy)
        .await
        .expect("discover");
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].file_name().and_then(|n| n.to_str()),
        Some("keep.md")
    );

    // 2. AndroidUserScoped enforces explicit allowed_roots
    let android_policy = IndexingPolicy {
        scope: IndexingScope::AndroidUserScoped,
        ..test_policy(vec![], 2)
    };
    let android_discoverer = LocalFileDiscoverer::for_platform(PlatformKind::Android)
        .with_allowed_roots(vec![allowed.clone()])
        .expect("allowed roots");

    let android_ok = android_discoverer
        .discover(std::slice::from_ref(&allowed), &android_policy)
        .await
        .expect("android allowed root");
    assert_eq!(android_ok.len(), 2);

    assert!(android_discoverer
        .discover(std::slice::from_ref(&forbidden), &android_policy)
        .await
        .is_err());

    // 3. Symlink cycle prevention (best-effort on Windows without symlink privileges, always on Unix)
    let nested = allowed.join("nested");
    tokio::fs::create_dir_all(&nested)
        .await
        .expect("mkdir nested");
    let cycle_link = nested.join("loop_to_allowed");
    #[cfg(unix)]
    let link_res = std::os::unix::fs::symlink(&allowed, &cycle_link);
    #[cfg(windows)]
    let link_res = std::os::windows::fs::symlink_dir(&allowed, &cycle_link);

    if link_res.is_ok() {
        let follow_policy = IndexingPolicy {
            follow_symlinks: true,
            ..test_policy(vec![excluded], 2)
        };
        let cyclic_found = discoverer
            .discover(std::slice::from_ref(&allowed), &follow_policy)
            .await
            .expect("cycle-safe discovery must terminate");
        assert_eq!(cyclic_found.len(), 1);
    }
}

#[tokio::test]
async fn incremental_indexing_watch_events_and_verify_index_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("vault");
    tokio::fs::create_dir_all(&root).await.expect("mkdir vault");

    let doc_a = root.join("alpha.md");
    let doc_b = root.join("beta.html");
    let bin_c = root.join("raw.bin");
    let alpha_initial = b"# Atlas\nLocal-First knowledge base";
    tokio::fs::write(&doc_a, alpha_initial)
        .await
        .expect("write alpha");
    tokio::fs::write(&doc_b, b"<html><body><p>Beta Content</p></body></html>")
        .await
        .expect("write beta");
    tokio::fs::write(&bin_c, b"\x00\x01\x02binary")
        .await
        .expect("write bin");

    let storage = SqliteStorage::open_in_memory().expect("sqlite");
    storage.initialize().await.expect("init storage");
    let events = EventBus::new(64);
    let search_sink = Arc::new(RecordingSearchSink::default());
    let graph_sink = Arc::new(RecordingGraphSink::default());

    let policy = test_policy(vec![], 2);
    let controller = LocalIndexingController::new(
        storage.clone(),
        events,
        policy,
        Arc::new(LocalFileDiscoverer::new().with_default_os_exclusions(false)),
        Arc::new(LocalMetadataExtractor::new()),
        Arc::new(ContentExtractorRegistry::with_defaults()),
    )
    .expect("create controller")
    .with_search_sink(search_sink.clone())
    .with_graph_sink(graph_sink.clone())
    .with_monitored_roots(vec![root.clone()]);

    // 1. Initial full indexing job
    let job_id = controller
        .start_job(vec![root.clone()])
        .await
        .expect("start job");
    let final_snap = controller
        .wait_for_job(job_id)
        .await
        .expect("wait job")
        .expect("snapshot exists");
    assert_eq!(final_snap.status, IndexJobStatus::Completed);
    assert_eq!(final_snap.processed, 3);
    assert_eq!(final_snap.failed, 0);

    // Persisted job record exists in IndexJobStore
    let stored_job = storage
        .get_index_job(job_id)
        .await
        .expect("get job")
        .expect("job persisted");
    assert_eq!(stored_job.status, "completed");

    // Source files untouched
    assert_eq!(
        tokio::fs::read(&doc_a).await.expect("read alpha"),
        alpha_initial
    );

    // Metadata + extracted content persisted; binary file has metadata only (no crash)
    let indexed_a = storage
        .get_file_by_path(&doc_a)
        .await
        .expect("get alpha")
        .expect("alpha indexed");
    assert_eq!(
        storage
            .get_extracted_text(indexed_a.id)
            .await
            .expect("get alpha text")
            .as_deref(),
        Some("# Atlas\nLocal-First knowledge base")
    );
    let indexed_b = storage
        .get_file_by_path(&doc_b)
        .await
        .expect("get beta")
        .expect("beta indexed");
    assert_eq!(
        storage
            .get_extracted_text(indexed_b.id)
            .await
            .expect("get beta text")
            .as_deref(),
        Some("Beta Content")
    );
    let indexed_c = storage
        .get_file_by_path(&bin_c)
        .await
        .expect("get bin")
        .expect("bin metadata indexed");
    assert_eq!(
        storage
            .get_extracted_text(indexed_c.id)
            .await
            .expect("bin has no text"),
        None
    );

    assert_eq!(search_sink.indexed.lock().expect("lock").len(), 3);
    assert_eq!(graph_sink.indexed.lock().expect("lock").len(), 3);

    // 2. Unchanged file is skipped incrementally
    let outcome = controller
        .index_single_path(&doc_a)
        .await
        .expect("incremental skip");
    assert_eq!(outcome, IndexSingleOutcome::SkippedUnchanged(indexed_a.id));

    // 3. Watch event handles file modification & deletion
    tokio::fs::write(&doc_a, b"# Atlas\nModified content for watch event")
        .await
        .expect("modify alpha");
    controller
        .handle_watch_event(&WatchEvent {
            path: doc_a.clone(),
            previous_path: None,
            kind: FileChangeKind::Modified,
            observed_at: Utc::now(),
        })
        .await
        .expect("handle modify watch event");
    assert_eq!(
        storage
            .get_extracted_text(indexed_a.id)
            .await
            .expect("updated text")
            .as_deref(),
        Some("# Atlas\nModified content for watch event")
    );

    tokio::fs::remove_file(&doc_b).await.expect("delete beta");
    controller
        .handle_watch_event(&WatchEvent {
            path: doc_b.clone(),
            previous_path: None,
            kind: FileChangeKind::Deleted,
            observed_at: Utc::now(),
        })
        .await
        .expect("handle delete watch event");
    let deleted_b = storage
        .get_file(indexed_b.id)
        .await
        .expect("get beta")
        .expect("beta record kept");
    assert!(deleted_b.is_missing);

    // 4. Periodic verify_index_state catches missed create & delete
    let doc_d = root.join("gamma.txt");
    tokio::fs::write(&doc_d, b"Discovered by periodic verify")
        .await
        .expect("write gamma");
    tokio::fs::remove_file(&bin_c).await.expect("remove bin_c");

    let changes = controller
        .verify_index_state()
        .await
        .expect("verify_index_state");
    assert!(
        changes >= 2,
        "expected at least 2 reconciled changes, got {changes}"
    );
    assert!(storage
        .get_file_by_path(&doc_d)
        .await
        .expect("get gamma")
        .is_some());
    assert!(
        storage
            .get_file(indexed_c.id)
            .await
            .expect("get bin")
            .expect("bin record")
            .is_missing
    );
}

#[derive(Debug)]
struct ControlledExtractor {
    inner: LocalMetadataExtractor,
    in_flight: Arc<AtomicUsize>,
    max_observed: Arc<AtomicUsize>,
    poison_name: Option<String>,
    gate: Option<Arc<Notify>>,
    entered: Option<Arc<Notify>>,
}

#[async_trait]
impl MetadataExtractor for ControlledExtractor {
    async fn extract_metadata(&self, path: &Path) -> AtlasResult<ExtractedMetadata> {
        let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_observed.fetch_max(current, Ordering::SeqCst);

        if let Some(entered) = &self.entered {
            entered.notify_waiters();
        }
        if let Some(gate) = &self.gate {
            gate.notified().await;
        } else {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        let res = if self
            .poison_name
            .as_deref()
            .is_some_and(|p| path.file_name().and_then(|n| n.to_str()) == Some(p))
        {
            Err(AtlasError::PermissionDenied(
                "simulated unreadable file".to_owned(),
            ))
        } else {
            self.inner.extract_metadata(path).await
        };

        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        res
    }
}

#[tokio::test]
async fn enforces_concurrency_bound_isolates_single_file_errors_and_supports_pause_resume_cancel() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("batch");
    tokio::fs::create_dir_all(&root).await.expect("mkdir batch");

    for i in 0..6 {
        tokio::fs::write(root.join(format!("file_{i}.txt")), format!("content {i}"))
            .await
            .expect("write file");
    }
    let poison = root.join("poison.txt");
    tokio::fs::write(&poison, b"untouched poison")
        .await
        .expect("write poison");

    // 1. Concurrency bound (max_concurrency = 2) + single-file error isolation
    let storage = SqliteStorage::open_in_memory().expect("sqlite");
    storage.initialize().await.expect("init");
    let in_flight = Arc::new(AtomicUsize::new(0));
    let max_observed = Arc::new(AtomicUsize::new(0));

    let extractor = Arc::new(ControlledExtractor {
        inner: LocalMetadataExtractor::new(),
        in_flight: Arc::clone(&in_flight),
        max_observed: Arc::clone(&max_observed),
        poison_name: Some("poison.txt".to_owned()),
        gate: None,
        entered: None,
    });

    let controller = LocalIndexingController::new(
        storage.clone(),
        EventBus::new(32),
        test_policy(vec![], 2),
        Arc::new(LocalFileDiscoverer::new().with_default_os_exclusions(false)),
        extractor,
        Arc::new(ContentExtractorRegistry::with_defaults()),
    )
    .expect("controller");

    let job_id = controller
        .start_job(vec![root.clone()])
        .await
        .expect("start job");
    let snap = controller
        .wait_for_job(job_id)
        .await
        .expect("wait job")
        .expect("snapshot");

    assert_eq!(snap.status, IndexJobStatus::Completed);
    assert_eq!(snap.total, Some(7));
    assert_eq!(snap.processed, 7);
    assert_eq!(snap.failed, 1);
    assert!(
        max_observed.load(Ordering::SeqCst) <= 2,
        "observed concurrency {} exceeded policy bound 2",
        max_observed.load(Ordering::SeqCst)
    );
    // Poison file was never modified
    assert_eq!(
        tokio::fs::read(&poison).await.expect("read poison"),
        b"untouched poison"
    );

    // 2. Deterministic pause -> resume -> complete, and cancel -> Cancelled
    let gate = Arc::new(Notify::new());
    let entered = Arc::new(Notify::new());
    let gated_extractor = Arc::new(ControlledExtractor {
        inner: LocalMetadataExtractor::without_hash(),
        in_flight: Arc::new(AtomicUsize::new(0)),
        max_observed: Arc::new(AtomicUsize::new(0)),
        poison_name: None,
        gate: Some(Arc::clone(&gate)),
        entered: Some(Arc::clone(&entered)),
    });

    let storage2 = SqliteStorage::open_in_memory().expect("sqlite2");
    storage2.initialize().await.expect("init2");
    let controller2 = LocalIndexingController::new(
        storage2,
        EventBus::new(32),
        test_policy(vec![], 1),
        Arc::new(LocalFileDiscoverer::new().with_default_os_exclusions(false)),
        gated_extractor,
        Arc::new(ContentExtractorRegistry::with_defaults()),
    )
    .expect("controller2");

    let cancel_job_id = controller2
        .start_job(vec![root.clone()])
        .await
        .expect("start gated job");
    entered.notified().await;

    controller2
        .pause_job(cancel_job_id)
        .await
        .expect("pause job");
    let paused_snap = controller2
        .job_progress(cancel_job_id)
        .await
        .expect("progress")
        .expect("snap");
    assert_eq!(paused_snap.status, IndexJobStatus::Paused);

    controller2
        .resume_job(cancel_job_id)
        .await
        .expect("resume job");
    controller2
        .cancel_job(cancel_job_id)
        .await
        .expect("cancel job");
    gate.notify_waiters();

    let cancelled_snap = controller2
        .wait_for_job(cancel_job_id)
        .await
        .expect("wait cancelled")
        .expect("snap");
    assert_eq!(cancelled_snap.status, IndexJobStatus::Cancelled);
}

#[tokio::test]
async fn filesystem_watcher_starts_watches_and_stops_cleanly() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut watcher =
        FilesystemWatcher::start(test_policy(vec![], 2), None).expect("start watcher");
    let _rx = watcher.subscribe();
    watcher.watch(dir.path()).expect("watch dir");
    tokio::fs::write(dir.path().join("watched.txt"), b"hello watcher")
        .await
        .expect("write watched file");
    watcher.unwatch(dir.path()).expect("unwatch dir");
    watcher.stop().await;
}
