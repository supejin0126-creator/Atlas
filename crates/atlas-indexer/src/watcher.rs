//! Asynchronous filesystem watcher backed by `notify` (spec.md 8.4 & 18.1).
//!
//! Maps OS file-change notifications into [`WatchEvent`], applies policy exclusions,
//! broadcasts events asynchronously, and optionally triggers incremental updates on
//! [`LocalIndexingController`] without ever blocking async or UI threads.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use notify::event::{ModifyKind, RenameMode};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use atlas_core::{AtlasError, AtlasResult, FileChangeKind};

use crate::pipeline::LocalIndexingController;
use crate::{IndexingPolicy, WatchEvent};

const RAW_EVENT_CHANNEL_CAPACITY: usize = 512;
const BROADCAST_CHANNEL_CAPACITY: usize = 256;

/// Maps a raw [`notify::Event`] into zero or more Atlas [`WatchEvent`] values.
#[must_use]
pub fn map_notify_event(event: &Event, policy: &IndexingPolicy) -> Vec<WatchEvent> {
    let observed_at = Utc::now();
    let mut mapped = Vec::new();

    match &event.kind {
        EventKind::Create(_) => {
            for path in &event.paths {
                if !policy.is_excluded(path) {
                    mapped.push(WatchEvent {
                        path: path.clone(),
                        previous_path: None,
                        kind: FileChangeKind::Created,
                        observed_at,
                    });
                }
            }
        }
        EventKind::Remove(_) => {
            for path in &event.paths {
                if !policy.is_excluded(path) {
                    mapped.push(WatchEvent {
                        path: path.clone(),
                        previous_path: None,
                        kind: FileChangeKind::Deleted,
                        observed_at,
                    });
                }
            }
        }
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) if event.paths.len() >= 2 => {
            let from = &event.paths[0];
            let to = &event.paths[1];
            if !policy.is_excluded(to) {
                let kind = if from.parent() == to.parent() {
                    FileChangeKind::Renamed
                } else {
                    FileChangeKind::Moved
                };
                mapped.push(WatchEvent {
                    path: to.clone(),
                    previous_path: Some(from.clone()),
                    kind,
                    observed_at,
                });
            } else if !policy.is_excluded(from) {
                mapped.push(WatchEvent {
                    path: from.clone(),
                    previous_path: None,
                    kind: FileChangeKind::Deleted,
                    observed_at,
                });
            }
        }
        EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
            for path in &event.paths {
                if !policy.is_excluded(path) {
                    mapped.push(WatchEvent {
                        path: path.clone(),
                        previous_path: None,
                        kind: FileChangeKind::Deleted,
                        observed_at,
                    });
                }
            }
        }
        EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
            for path in &event.paths {
                if !policy.is_excluded(path) {
                    mapped.push(WatchEvent {
                        path: path.clone(),
                        previous_path: None,
                        kind: FileChangeKind::Created,
                        observed_at,
                    });
                }
            }
        }
        EventKind::Modify(ModifyKind::Name(_)) => {
            for path in &event.paths {
                if !policy.is_excluded(path) {
                    mapped.push(WatchEvent {
                        path: path.clone(),
                        previous_path: None,
                        kind: FileChangeKind::Renamed,
                        observed_at,
                    });
                }
            }
        }
        EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_) | ModifyKind::Any) => {
            for path in &event.paths {
                if !policy.is_excluded(path) {
                    mapped.push(WatchEvent {
                        path: path.clone(),
                        previous_path: None,
                        kind: FileChangeKind::Modified,
                        observed_at,
                    });
                }
            }
        }
        EventKind::Access(_) | EventKind::Any | EventKind::Other | EventKind::Modify(_) => {}
    }

    mapped
}

/// Non-blocking cross-platform filesystem watcher feeding incremental updates.
pub struct FilesystemWatcher {
    watcher: Option<RecommendedWatcher>,
    broadcast_tx: broadcast::Sender<WatchEvent>,
    cancel: CancellationToken,
    forwarder: Option<JoinHandle<()>>,
    watched_paths: Vec<PathBuf>,
}

impl fmt::Debug for FilesystemWatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FilesystemWatcher")
            .field("active", &self.watcher.is_some())
            .field("watched_count", &self.watched_paths.len())
            .finish()
    }
}

impl FilesystemWatcher {
    /// Starts a filesystem watcher with an optional [`LocalIndexingController`] to automatically
    /// apply incremental updates on every observed change.
    pub fn start(
        policy: IndexingPolicy,
        controller: Option<Arc<LocalIndexingController>>,
    ) -> AtlasResult<Self> {
        policy.validate()?;

        let (raw_tx, mut raw_rx) = mpsc::channel::<Event>(RAW_EVENT_CHANNEL_CAPACITY);
        let (broadcast_tx, _) = broadcast::channel(BROADCAST_CHANNEL_CAPACITY);
        let cancel = CancellationToken::new();

        let watcher = RecommendedWatcher::new(
            move |res: notify::Result<Event>| match res {
                Ok(event) => {
                    if raw_tx.try_send(event).is_err() {
                        tracing::warn!(
                            "filesystem watcher queue full; periodic verify_index_state will reconcile"
                        );
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "filesystem watcher reported OS error");
                }
            },
            Config::default(),
        )
        .map_err(|e| AtlasError::Internal(format!("failed to initialize OS file watcher: {e}")))?;

        let fwd_cancel = cancel.clone();
        let fwd_broadcast = broadcast_tx.clone();
        let forwarder = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = fwd_cancel.cancelled() => break,
                    maybe_evt = raw_rx.recv() => {
                        let Some(raw_event) = maybe_evt else {
                            break;
                        };
                        let mapped = map_notify_event(&raw_event, &policy);
                        for watch_evt in mapped {
                            let _ = fwd_broadcast.send(watch_evt.clone());
                            if let Some(ctrl) = &controller {
                                if let Err(err) = ctrl.handle_watch_event(&watch_evt).await {
                                    tracing::warn!(
                                        change = ?watch_evt.kind,
                                        error = %err,
                                        "incremental watch handler failed; isolated"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            watcher: Some(watcher),
            broadcast_tx,
            cancel,
            forwarder: Some(forwarder),
            watched_paths: Vec::new(),
        })
    }

    /// Registers a directory (or file) to be watched recursively.
    pub fn watch(&mut self, path: &Path) -> AtlasResult<()> {
        if path.as_os_str().is_empty() {
            return Err(AtlasError::Validation(
                "watch path must not be empty".to_owned(),
            ));
        }
        let watcher = self.watcher.as_mut().ok_or_else(|| {
            AtlasError::Cancelled("filesystem watcher has already been stopped".to_owned())
        })?;
        watcher
            .watch(path, RecursiveMode::Recursive)
            .map_err(|e| AtlasError::Internal(format!("failed to watch path: {e}")))?;
        self.watched_paths.push(path.to_path_buf());
        Ok(())
    }

    /// Unregisters a previously watched path.
    pub fn unwatch(&mut self, path: &Path) -> AtlasResult<()> {
        if let Some(watcher) = self.watcher.as_mut() {
            watcher
                .unwatch(path)
                .map_err(|e| AtlasError::Internal(format!("failed to unwatch path: {e}")))?;
        }
        self.watched_paths.retain(|p| p != path);
        Ok(())
    }

    /// Subscribes to normalized [`WatchEvent`] notifications emitted by this watcher.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<WatchEvent> {
        self.broadcast_tx.subscribe()
    }

    /// Gracefully stops the OS watcher and awaits the async event forwarder task.
    pub async fn stop(&mut self) {
        self.cancel.cancel();
        self.watcher = None;
        if let Some(handle) = self.forwarder.take() {
            let _ = handle.await;
        }
    }
}

impl Drop for FilesystemWatcher {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.watcher = None;
        if let Some(handle) = self.forwarder.take() {
            handle.abort();
        }
    }
}
