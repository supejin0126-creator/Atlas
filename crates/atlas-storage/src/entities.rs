//! Storage entity data contracts matching spec.md Section 6.2.
//!
//! Original user files are never blindly duplicated into SQLite; these records
//! represent Atlas-managed metadata, graph structure, soundboard references,
//! vocabulary items, learning schedules, and user settings.

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use atlas_core::{
    CollectionId, EdgeId, FileId, IndexJobId, LearningRecordId, NodeId, SoundId, TagId,
    VocabularyDeckId, VocabularyId,
};

/// `File` entity: metadata record for a local filesystem entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    /// Stable file identifier.
    pub id: FileId,
    /// Canonical or user-scoped local path.
    pub path: PathBuf,
    /// File name without parent directory.
    pub name: String,
    /// Optional lowercase file extension without leading dot.
    pub extension: Option<String>,
    /// File size in bytes.
    pub size_bytes: u64,
    /// Optional cryptographic content hash (e.g. SHA-256 hex).
    pub content_hash: Option<String>,
    /// Last filesystem modification timestamp.
    pub modified_at: Option<DateTime<Utc>>,
    /// Most recent successful indexing timestamp.
    pub indexed_at: Option<DateTime<Utc>>,
    /// True if the original file could not be found on disk during verification.
    pub is_missing: bool,
}

/// `Node` entity: knowledge graph node stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeRecord {
    /// Stable node identifier.
    pub id: NodeId,
    /// Node category (e.g. `file`, `folder`, `document`, `note`, `tag`, `collection`).
    pub kind: String,
    /// Display title.
    pub title: String,
    /// Optional linked file record.
    pub file_id: Option<FileId>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Last update timestamp.
    pub updated_at: DateTime<Utc>,
}

/// `Edge` entity: directed or associative link between two knowledge graph nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeRecord {
    /// Stable edge identifier.
    pub id: EdgeId,
    /// Source node identifier.
    pub source_node_id: NodeId,
    /// Target node identifier.
    pub target_node_id: NodeId,
    /// Edge relation type (e.g. `related`, `contains`, `references`, `user_defined`).
    pub kind: String,
    /// True if manually created by the user (protected from auto-link deletion).
    pub is_manual: bool,
    /// Origin/rule provenance for auto-generated edges (spec.md 10.4).
    pub provenance: Option<String>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// `Tag` entity: user or metadata tag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagRecord {
    /// Stable tag identifier.
    pub id: TagId,
    /// Normalized tag name.
    pub name: String,
    /// Optional hex color code.
    pub color: Option<String>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// `NodeTag` entity: join record linking a [`NodeRecord`] and a [`TagRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeTagRecord {
    /// Tagged node identifier.
    pub node_id: NodeId,
    /// Applied tag identifier.
    pub tag_id: TagId,
    /// Timestamp when the tag was attached.
    pub tagged_at: DateTime<Utc>,
}

/// `IndexJob` entity: persisted indexing job execution record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexJobRecord {
    /// Stable indexing job identifier.
    pub id: IndexJobId,
    /// Root path targeted by the job.
    pub root_path: PathBuf,
    /// Execution status slug (`pending`, `running`, `paused`, `completed`, `cancelled`, `failed`).
    pub status: String,
    /// Items processed so far.
    pub processed_items: u64,
    /// Failed items count.
    pub failed_items: u64,
    /// Job start timestamp.
    pub started_at: DateTime<Utc>,
    /// Optional completion timestamp.
    pub finished_at: Option<DateTime<Utc>>,
}

/// `Collection` entity: user-curated group of files or notes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionRecord {
    /// Stable collection identifier.
    pub id: CollectionId,
    /// Collection display name.
    pub name: String,
    /// Optional description.
    pub description: Option<String>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// `CollectionItem` join entity linking a [`CollectionRecord`] to a [`NodeRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionItemRecord {
    /// Parent collection identifier.
    pub collection_id: CollectionId,
    /// Member node identifier.
    pub node_id: NodeId,
    /// Timestamp when added to the collection.
    pub added_at: DateTime<Utc>,
}

/// `Sound` entity: registered soundboard audio entry (spec.md 6.4 & 11.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoundRecord {
    /// Stable sound identifier.
    pub id: SoundId,
    /// Display name.
    pub name: String,
    /// Original referenced path or internal library path.
    pub file_path: PathBuf,
    /// True if copied into Atlas's internal library; false if referencing original path.
    pub is_copied_to_library: bool,
    /// File size in bytes.
    pub size_bytes: u64,
    /// Duration in milliseconds, if decoded.
    pub duration_ms: Option<u64>,
    /// Optional category name.
    pub category: Option<String>,
    /// Optional user description.
    pub description: Option<String>,
    /// Favorite marker.
    pub is_favorite: bool,
    /// Optional keyboard shortcut string.
    pub shortcut: Option<String>,
    /// Registration timestamp.
    pub registered_at: DateTime<Utc>,
}

/// `VocabularyDeck` entity: user-defined deck organizing vocabulary entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabularyDeckRecord {
    /// Stable deck identifier.
    pub id: VocabularyDeckId,
    /// Deck display title.
    pub name: String,
    /// Optional description.
    pub description: Option<String>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// `Vocabulary` entity: English vocabulary item stored in local SQLite (spec.md 12.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabularyRecord {
    /// Stable vocabulary identifier.
    pub id: VocabularyId,
    /// Owning deck identifier.
    pub deck_id: VocabularyDeckId,
    /// English word (required).
    pub word: String,
    /// Korean meaning (required).
    pub meaning: String,
    /// Optional phonetic/pronunciation guide.
    pub pronunciation: Option<String>,
    /// Optional example sentence.
    pub example: Option<String>,
    /// Optional part of speech.
    pub part_of_speech: Option<String>,
    /// Optional user memo.
    pub memo: Option<String>,
    /// Optional user-selected difficulty (1..=5).
    pub difficulty: Option<u8>,
    /// Registration timestamp.
    pub created_at: DateTime<Utc>,
}

/// `LearningRecord` entity: individual vocabulary review outcome (spec.md 12.7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearningRecord {
    /// Stable record identifier.
    pub id: LearningRecordId,
    /// Reviewed vocabulary item identifier.
    pub vocabulary_id: VocabularyId,
    /// Study mode slug (`flashcard`, `multiple_choice`, `subjective`, `random`, `wrong_review`).
    pub mode: String,
    /// Whether the user answered correctly.
    pub is_correct: bool,
    /// Review timestamp.
    pub reviewed_at: DateTime<Utc>,
}

/// `LearningSchedule` entity: Spaced Repetition System (SRS) scheduling state (spec.md 12.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearningScheduleRecord {
    /// Associated vocabulary identifier.
    pub vocabulary_id: VocabularyId,
    /// Status slug (`new`, `learning`, `due_for_review`, `mastered`).
    pub status: String,
    /// Current interval in days.
    pub interval_days: u32,
    /// Consecutive correct answers.
    pub streak: u32,
    /// Total wrong answers recorded.
    pub wrong_count: u32,
    /// Next scheduled review timestamp.
    pub next_review_at: DateTime<Utc>,
    /// Last updated timestamp.
    pub updated_at: DateTime<Utc>,
}

/// `UserSettings` entity: key-value persisted user preference entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSettingRecord {
    /// Unique setting key.
    pub key: String,
    /// JSON-encoded setting value.
    pub value_json: String,
    /// Last modification timestamp.
    pub updated_at: DateTime<Utc>,
}
