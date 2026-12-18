//! Storage backend, metadata store, and content store trait contracts.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use atlas_core::{AtlasResult, CollectionId, FileId, TagId};

use crate::entities::{CollectionRecord, FileRecord, TagRecord, UserSettingRecord};

/// Health and pragma diagnostic snapshot for the local SQLite database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseHealth {
    /// Latest applied schema migration version (`0` for Phase 0 bootstrap).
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

/// Core database lifecycle, integrity, and backup/restore contract (spec.md 6.3, 17.2).
#[async_trait]
pub trait StorageBackend: Send + Sync {
    /// Initializes storage, applies safety pragmas, and runs bootstrap migrations.
    async fn initialize(&self) -> AtlasResult<()>;

    /// Returns the currently applied schema version.
    async fn current_schema_version(&self) -> AtlasResult<u32>;

    /// Executes a full SQLite integrity check.
    async fn integrity_check(&self) -> AtlasResult<bool>;

    /// Returns comprehensive health metadata for the database.
    async fn health_check(&self) -> AtlasResult<DatabaseHealth>;

    /// Creates a consistent local backup at `destination`.
    async fn backup(&self, destination: &Path) -> AtlasResult<BackupMetadata>;

    /// Restores the database from a verified local backup at `source`.
    async fn restore(&self, source: &Path) -> AtlasResult<()>;
}

/// Metadata repository contract for Phase 1+ consumers.
#[async_trait]
pub trait MetadataStore: Send + Sync {
    /// Inserts or updates a file metadata record.
    async fn upsert_file(&self, record: &FileRecord) -> AtlasResult<()>;

    /// Looks up a file metadata record by ID.
    async fn get_file(&self, id: FileId) -> AtlasResult<Option<FileRecord>>;

    /// Marks a file as missing without deleting historical graph/metadata context.
    async fn mark_file_missing(&self, id: FileId) -> AtlasResult<()>;

    /// Inserts or updates a tag record.
    async fn upsert_tag(&self, tag: &TagRecord) -> AtlasResult<()>;

    /// Looks up a tag by ID.
    async fn get_tag(&self, id: TagId) -> AtlasResult<Option<TagRecord>>;

    /// Inserts or updates a collection record.
    async fn upsert_collection(&self, collection: &CollectionRecord) -> AtlasResult<()>;

    /// Looks up a collection by ID.
    async fn get_collection(&self, id: CollectionId) -> AtlasResult<Option<CollectionRecord>>;

    /// Persists a user setting entry.
    async fn set_setting(&self, setting: &UserSettingRecord) -> AtlasResult<()>;

    /// Retrieves a user setting entry by key.
    async fn get_setting(&self, key: &str) -> AtlasResult<Option<UserSettingRecord>>;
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
