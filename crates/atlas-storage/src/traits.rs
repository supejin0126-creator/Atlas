//! Storage backend, metadata store, content store, graph store, and index job store traits.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use atlas_core::{AtlasResult, CollectionId, EdgeId, FileId, IndexJobId, NodeId, TagId};

use crate::entities::{
    CollectionRecord, EdgeRecord, FileRecord, IndexJobRecord, NodeRecord, TagRecord,
    UserSettingRecord,
};

/// Health and pragma diagnostic snapshot for the local SQLite database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseHealth {
    /// Latest applied schema migration version.
    pub schema_version: u32,
    /// Active SQLite journal mode (e.g. `wal` or `memory`).
    pub journal_mode: String,
    /// Whether `PRAGMA foreign_keys` is enforced.
    pub foreign_keys_enabled: bool,
    /// Whether `PRAGMA integrity_check` reported `"ok"`.
    pub integrity_ok: bool,
}

/// Metadata for an applied schema migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationInfo {
    /// Monotonically increasing migration version number.
    pub version: u32,
    /// Human-readable migration name.
    pub name: String,
    /// UTC timestamp when applied.
    pub applied_at: DateTime<Utc>,
}

/// Metadata describing a local database backup file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupMetadata {
    /// Path to the backup artifact.
    pub path: PathBuf,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Backup size in bytes.
    pub size_bytes: u64,
    /// Schema version at backup time.
    pub schema_version: u32,
}

/// Result summary from a SQLite WAL checkpoint operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalCheckpointStats {
    /// `0` if checkpoint completed without busy readers, `1` otherwise.
    pub busy: i64,
    /// Total pages in the WAL file.
    pub log_pages: i64,
    /// Pages successfully moved back to the main database file.
    pub checkpointed_pages: i64,
}

/// Core database lifecycle, integrity, and backup/restore contract (spec.md 6.3, 17.2).
#[async_trait]
pub trait StorageBackend: Send + Sync {
    /// Initializes storage, applies safety pragmas, and runs pending transactional migrations.
    async fn initialize(&self) -> AtlasResult<()>;

    /// Returns the currently applied schema version.
    async fn current_schema_version(&self) -> AtlasResult<u32>;

    /// Executes a full SQLite integrity check.
    async fn integrity_check(&self) -> AtlasResult<bool>;

    /// Returns comprehensive health metadata for the database.
    async fn health_check(&self) -> AtlasResult<DatabaseHealth>;

    /// Creates a consistent local backup at `destination`.
    async fn backup(&self, destination: &Path) -> AtlasResult<BackupMetadata>;

    /// Restores the database from a verified local backup at `source` with rollback on failure.
    async fn restore(&self, source: &Path) -> AtlasResult<()>;
}

/// Metadata repository contract for files, tags, collections, and user settings.
#[async_trait]
pub trait MetadataStore: Send + Sync {
    /// Inserts or updates a file metadata record.
    async fn upsert_file(&self, record: &FileRecord) -> AtlasResult<()>;

    /// Looks up a file metadata record by ID.
    async fn get_file(&self, id: FileId) -> AtlasResult<Option<FileRecord>>;

    /// Looks up a file metadata record by exact local path.
    async fn get_file_by_path(&self, path: &Path) -> AtlasResult<Option<FileRecord>>;

    /// Lists file metadata records (optionally including missing files).
    async fn list_files(&self, include_missing: bool) -> AtlasResult<Vec<FileRecord>>;

    /// Marks a file as missing without deleting historical graph/metadata context.
    async fn mark_file_missing(&self, id: FileId) -> AtlasResult<()>;

    /// Permanently deletes a file metadata record from Atlas storage (does not touch OS file).
    async fn delete_file(&self, id: FileId) -> AtlasResult<bool>;

    /// Inserts or updates a tag record.
    async fn upsert_tag(&self, tag: &TagRecord) -> AtlasResult<()>;

    /// Looks up a tag by ID.
    async fn get_tag(&self, id: TagId) -> AtlasResult<Option<TagRecord>>;

    /// Lists all tags ordered alphabetically by name.
    async fn list_tags(&self) -> AtlasResult<Vec<TagRecord>>;

    /// Deletes a tag by ID.
    async fn delete_tag(&self, id: TagId) -> AtlasResult<bool>;

    /// Inserts or updates a collection record.
    async fn upsert_collection(&self, collection: &CollectionRecord) -> AtlasResult<()>;

    /// Looks up a collection by ID.
    async fn get_collection(&self, id: CollectionId) -> AtlasResult<Option<CollectionRecord>>;

    /// Lists all collections ordered alphabetically by name.
    async fn list_collections(&self) -> AtlasResult<Vec<CollectionRecord>>;

    /// Deletes a collection by ID.
    async fn delete_collection(&self, id: CollectionId) -> AtlasResult<bool>;

    /// Adds a node to a collection (idempotent).
    async fn add_collection_item(
        &self,
        collection_id: CollectionId,
        node_id: NodeId,
    ) -> AtlasResult<()>;

    /// Removes a node from a collection.
    async fn remove_collection_item(
        &self,
        collection_id: CollectionId,
        node_id: NodeId,
    ) -> AtlasResult<bool>;

    /// Lists node IDs belonging to a collection.
    async fn list_collection_nodes(&self, collection_id: CollectionId) -> AtlasResult<Vec<NodeId>>;

    /// Persists a user setting entry.
    async fn set_setting(&self, setting: &UserSettingRecord) -> AtlasResult<()>;

    /// Retrieves a user setting entry by key.
    async fn get_setting(&self, key: &str) -> AtlasResult<Option<UserSettingRecord>>;

    /// Lists all persisted user settings ordered by key.
    async fn list_settings(&self) -> AtlasResult<Vec<UserSettingRecord>>;

    /// Deletes a user setting by key.
    async fn delete_setting(&self, key: &str) -> AtlasResult<bool>;
}

/// Extracted document text/content contract kept separate from original user files (spec.md 6.1).
#[async_trait]
pub trait ContentStore: Send + Sync {
    /// Stores normalized extracted text associated with `file_id`.
    async fn put_extracted_text(&self, file_id: FileId, text: &str) -> AtlasResult<()>;

    /// Retrieves extracted text for `file_id`, if present.
    async fn get_extracted_text(&self, file_id: FileId) -> AtlasResult<Option<String>>;

    /// Removes extracted text when a file is purged from the index.
    async fn delete_extracted_text(&self, file_id: FileId) -> AtlasResult<()>;
}

/// Knowledge graph persistence contract for nodes, edges, and node-tag associations.
#[async_trait]
pub trait GraphStore: Send + Sync {
    /// Inserts or updates a knowledge graph node.
    async fn upsert_node(&self, node: &NodeRecord) -> AtlasResult<()>;

    /// Retrieves a node by ID.
    async fn get_node(&self, id: NodeId) -> AtlasResult<Option<NodeRecord>>;

    /// Lists nodes, optionally filtered by `kind`.
    async fn list_nodes(&self, kind: Option<&str>) -> AtlasResult<Vec<NodeRecord>>;

    /// Deletes a node and its incident edges.
    async fn delete_node(&self, id: NodeId) -> AtlasResult<bool>;

    /// Inserts or updates an edge after validating self-loop and provenance invariants.
    async fn upsert_edge(&self, edge: &EdgeRecord) -> AtlasResult<()>;

    /// Retrieves an edge by ID.
    async fn get_edge(&self, id: EdgeId) -> AtlasResult<Option<EdgeRecord>>;

    /// Lists all edges where `node_id` is either source or target.
    async fn edges_for_node(&self, node_id: NodeId) -> AtlasResult<Vec<EdgeRecord>>;

    /// Deletes an edge by ID.
    async fn delete_edge(&self, id: EdgeId) -> AtlasResult<bool>;

    /// Removes automatic edges matching `provenance` while strictly preserving manual edges (`is_manual = 1`).
    async fn clear_auto_edges_by_provenance(&self, provenance: &str) -> AtlasResult<u64>;

    /// Attaches a tag to a node (idempotent).
    async fn attach_tag(&self, node_id: NodeId, tag_id: TagId) -> AtlasResult<()>;

    /// Detaches a tag from a node.
    async fn detach_tag(&self, node_id: NodeId, tag_id: TagId) -> AtlasResult<bool>;

    /// Lists all tags attached to `node_id`.
    async fn tags_for_node(&self, node_id: NodeId) -> AtlasResult<Vec<TagRecord>>;

    /// Lists all node IDs tagged with `tag_id`.
    async fn nodes_for_tag(&self, tag_id: TagId) -> AtlasResult<Vec<NodeId>>;
}

/// Indexing job persistence contract (spec.md 6.2 & 8.5).
#[async_trait]
pub trait IndexJobStore: Send + Sync {
    /// Inserts or updates an indexing job record.
    async fn upsert_index_job(&self, job: &IndexJobRecord) -> AtlasResult<()>;

    /// Retrieves an indexing job by ID.
    async fn get_index_job(&self, id: IndexJobId) -> AtlasResult<Option<IndexJobRecord>>;

    /// Lists indexing jobs ordered newest-first, optionally filtered by status.
    async fn list_index_jobs(&self, status: Option<&str>) -> AtlasResult<Vec<IndexJobRecord>>;

    /// Deletes an indexing job record by ID.
    async fn delete_index_job(&self, id: IndexJobId) -> AtlasResult<bool>;
}
