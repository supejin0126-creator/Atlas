//! Asynchronous inter-module event bus backed by `tokio::sync::broadcast`.
//!
//! Privacy invariant: event payloads carry only non-sensitive structural identifiers,
//! states, and counters—never raw user file contents or personal text.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::error::{AtlasError, AtlasResult, ModuleHealth};
use crate::id::{FileId, IndexJobId, ModuleId, SoundId, VocabularyId};

/// Minimum broadcast ring-buffer capacity for [`EventBus`].
pub const MIN_EVENT_BUS_CAPACITY: usize = 16;

/// Default broadcast ring-buffer capacity for [`EventBus`].
pub const DEFAULT_EVENT_BUS_CAPACITY: usize = 256;

/// Kind of filesystem change emitted by `atlas-files` or `atlas-indexer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeKind {
    /// New file created or discovered.
    Created,
    /// Existing file modified.
    Modified,
    /// File moved to a new location.
    Moved,
    /// File renamed in place.
    Renamed,
    /// File deleted from disk.
    Deleted,
}

/// Playback transition state emitted by `atlas-soundboard`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackEventState {
    /// Playback started or resumed.
    Playing,
    /// Playback paused.
    Paused,
    /// Playback stopped or finished.
    Stopped,
    /// Sound file was missing or failed validation.
    Error,
}

/// Domain events broadcast between Atlas modules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AtlasEvent {
    /// Application startup completed.
    AppStarted,
    /// Application shutdown initiated.
    AppShuttingDown,
    /// A module transitioned between health/lifecycle states.
    ModuleStateChanged {
        /// Affected module identifier.
        module: ModuleId,
        /// New module health state.
        health: ModuleHealth,
    },
    /// A file was discovered or changed on the local filesystem.
    FileChanged {
        /// Identifier of the file record.
        file_id: FileId,
        /// Change classification.
        change: FileChangeKind,
    },
    /// Incremental progress update for an active indexing job.
    IndexProgress {
        /// Indexing job identifier.
        job_id: IndexJobId,
        /// Number of items processed so far.
        processed: u64,
        /// Total estimated items, if known.
        total: Option<u64>,
    },
    /// An indexing job finished.
    IndexCompleted {
        /// Indexing job identifier.
        job_id: IndexJobId,
        /// Successfully indexed count.
        indexed_count: u64,
        /// Failed item count (isolated without halting the app).
        failed_count: u64,
    },
    /// Knowledge graph nodes or edges changed.
    GraphUpdated {
        /// Number of nodes added or modified.
        nodes_changed: u64,
        /// Number of edges added or modified.
        edges_changed: u64,
    },
    /// Soundboard playback state changed.
    SoundPlaybackChanged {
        /// Affected sound identifier.
        sound_id: SoundId,
        /// New playback state.
        state: PlaybackEventState,
    },
    /// A vocabulary word was reviewed by the user.
    VocabularyReviewed {
        /// Reviewed vocabulary entry identifier.
        vocabulary_id: VocabularyId,
        /// Whether the answer was graded correct.
        correct: bool,
    },
    /// A local database or library backup completed.
    BackupCompleted {
        /// UTC timestamp of backup completion.
        completed_at: DateTime<Utc>,
    },
}

/// Timestamped, source-tagged event envelope delivered through [`EventBus`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventEnvelope {
    /// Unique event delivery ID.
    pub id: Uuid,
    /// UTC timestamp when the event was published.
    pub timestamp: DateTime<Utc>,
    /// Originating module identifier.
    pub source: ModuleId,
    /// Event payload.
    pub event: AtlasEvent,
}

/// Broadcast-based asynchronous event bus connecting Atlas modules.
#[derive(Debug, Clone)]
pub struct EventBus {
    sender: broadcast::Sender<EventEnvelope>,
}

impl EventBus {
    /// Creates a new event bus with at least [`MIN_EVENT_BUS_CAPACITY`] slots.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let bounded = capacity.max(MIN_EVENT_BUS_CAPACITY);
        let (sender, _) = broadcast::channel(bounded);
        Self { sender }
    }

    /// Publishes an event from `source` to all active subscribers.
    ///
    /// Returns the number of subscribers that received the event (0 if none are listening).
    pub fn publish(&self, source: ModuleId, event: AtlasEvent) -> usize {
        let envelope = EventEnvelope {
            id: Uuid::new_v4(),
            timestamp: Utc::now(),
            source,
            event,
        };
        self.sender.send(envelope).unwrap_or(0)
    }

    /// Creates a new subscriber handle receiving future events.
    #[must_use]
    pub fn subscribe(&self) -> EventSubscriber {
        EventSubscriber {
            receiver: self.sender.subscribe(),
        }
    }

    /// Returns the current number of active subscribers.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.sender.receiver_count()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(DEFAULT_EVENT_BUS_CAPACITY)
    }
}

/// Asynchronous receiver handle for [`EventBus`].
#[derive(Debug)]
pub struct EventSubscriber {
    receiver: broadcast::Receiver<EventEnvelope>,
}

impl EventSubscriber {
    /// Awaits the next event.
    ///
    /// If this subscriber lagged behind a burst of events, logs the skipped count
    /// and continues receiving the next available event without crashing.
    pub async fn recv(&mut self) -> AtlasResult<EventEnvelope> {
        loop {
            match self.receiver.recv().await {
                Ok(envelope) => return Ok(envelope),
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(
                        skipped_events = skipped,
                        "event subscriber lagged behind broadcast channel; continuing"
                    );
                }
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(AtlasError::Cancelled("event bus channel closed".to_owned()));
                }
            }
        }
    }

    /// Non-blocking receive attempt.
    pub fn try_recv(&mut self) -> Result<EventEnvelope, broadcast::error::TryRecvError> {
        self.receiver.try_recv()
    }
}
