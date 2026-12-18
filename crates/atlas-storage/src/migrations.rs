//! Transactional versioned SQLite schema migrations for Atlas Storage (spec.md 6.2 & 6.3).
//!
//! Smoothly upgrades both fresh databases and Phase 0 (`version = 0`) bootstrapped
//! databases to [`LATEST_SCHEMA_VERSION`].

use chrono::Utc;
use rusqlite::{params, Connection, TransactionBehavior};

use atlas_core::{AtlasError, AtlasResult};

use crate::codec::format_timestamp;

/// Phase 0 bootstrap schema version.
pub const PHASE0_SCHEMA_VERSION: u32 = 0;

/// Phase 0 bootstrap migration name.
pub const PHASE0_BOOTSTRAP_NAME: &str = "phase0_bootstrap";

/// Latest schema version supported by this build of `atlas-storage`.
pub const LATEST_SCHEMA_VERSION: u32 = 1;

/// Static definition of a forward-only SQLite migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MigrationDef {
    /// Strictly increasing migration version (>= 1).
    pub version: u32,
    /// Descriptive migration slug.
    pub name: &'static str,
    /// Transactional SQL batch executed when applying this migration.
    pub sql: &'static str,
}

/// Phase 1 core schema covering all 13 spec.md Section 6.2 entities plus
/// `collection_items` and `extracted_contents`.
const MIGRATION_V1_SQL: &str = r"
CREATE TABLE IF NOT EXISTS files (
    id TEXT PRIMARY KEY NOT NULL,
    path TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    extension TEXT,
    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
    content_hash TEXT,
    modified_at TEXT,
    indexed_at TEXT,
    is_missing INTEGER NOT NULL DEFAULT 0 CHECK (is_missing IN (0, 1))
);
CREATE INDEX IF NOT EXISTS idx_files_extension ON files(extension);
CREATE INDEX IF NOT EXISTS idx_files_content_hash ON files(content_hash);
CREATE INDEX IF NOT EXISTS idx_files_is_missing ON files(is_missing);

CREATE TABLE IF NOT EXISTS extracted_contents (
    file_id TEXT PRIMARY KEY NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    text_content TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS nodes (
    id TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('file', 'folder', 'document', 'note', 'tag', 'collection')),
    title TEXT NOT NULL,
    file_id TEXT REFERENCES files(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_nodes_kind ON nodes(kind);
CREATE INDEX IF NOT EXISTS idx_nodes_file_id ON nodes(file_id);

CREATE TABLE IF NOT EXISTS edges (
    id TEXT PRIMARY KEY NOT NULL,
    source_node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    target_node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('related', 'contains', 'references', 'parent_of', 'child_of', 'tagged_with', 'user_defined')),
    is_manual INTEGER NOT NULL DEFAULT 0 CHECK (is_manual IN (0, 1)),
    provenance TEXT,
    created_at TEXT NOT NULL,
    CHECK (source_node_id <> target_node_id),
    CHECK (is_manual = 1 OR (provenance IS NOT NULL AND length(trim(provenance)) > 0))
);
CREATE INDEX IF NOT EXISTS idx_edges_source ON edges(source_node_id);
CREATE INDEX IF NOT EXISTS idx_edges_target ON edges(target_node_id);
CREATE INDEX IF NOT EXISTS idx_edges_manual ON edges(is_manual);

CREATE TABLE IF NOT EXISTS tags (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL UNIQUE CHECK (length(trim(name)) > 0),
    color TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS node_tags (
    node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    tag_id TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    tagged_at TEXT NOT NULL,
    PRIMARY KEY (node_id, tag_id)
);
CREATE INDEX IF NOT EXISTS idx_node_tags_tag_id ON node_tags(tag_id);

CREATE TABLE IF NOT EXISTS index_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    root_path TEXT NOT NULL CHECK (length(trim(root_path)) > 0),
    status TEXT NOT NULL CHECK (status IN ('pending', 'running', 'paused', 'completed', 'cancelled', 'failed')),
    processed_items INTEGER NOT NULL DEFAULT 0 CHECK (processed_items >= 0),
    failed_items INTEGER NOT NULL DEFAULT 0 CHECK (failed_items >= 0),
    started_at TEXT NOT NULL,
    finished_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_index_jobs_status ON index_jobs(status);

CREATE TABLE IF NOT EXISTS collections (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL UNIQUE CHECK (length(trim(name)) > 0),
    description TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS collection_items (
    collection_id TEXT NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    added_at TEXT NOT NULL,
    PRIMARY KEY (collection_id, node_id)
);
CREATE INDEX IF NOT EXISTS idx_collection_items_node_id ON collection_items(node_id);

CREATE TABLE IF NOT EXISTS sounds (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    file_path TEXT NOT NULL CHECK (length(trim(file_path)) > 0),
    is_copied_to_library INTEGER NOT NULL DEFAULT 0 CHECK (is_copied_to_library IN (0, 1)),
    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
    duration_ms INTEGER CHECK (duration_ms IS NULL OR duration_ms >= 0),
    category TEXT,
    description TEXT,
    is_favorite INTEGER NOT NULL DEFAULT 0 CHECK (is_favorite IN (0, 1)),
    shortcut TEXT UNIQUE,
    registered_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sounds_category ON sounds(category);
CREATE INDEX IF NOT EXISTS idx_sounds_favorite ON sounds(is_favorite);

CREATE TABLE IF NOT EXISTS vocabulary_decks (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL UNIQUE CHECK (length(trim(name)) > 0),
    description TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS vocabulary (
    id TEXT PRIMARY KEY NOT NULL,
    deck_id TEXT NOT NULL REFERENCES vocabulary_decks(id) ON DELETE CASCADE,
    word TEXT NOT NULL CHECK (length(trim(word)) > 0),
    meaning TEXT NOT NULL CHECK (length(trim(meaning)) > 0),
    pronunciation TEXT,
    example TEXT,
    part_of_speech TEXT,
    memo TEXT,
    difficulty INTEGER CHECK (difficulty IS NULL OR (difficulty >= 1 AND difficulty <= 5)),
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vocabulary_deck_id ON vocabulary(deck_id);
CREATE INDEX IF NOT EXISTS idx_vocabulary_word ON vocabulary(word);

CREATE TABLE IF NOT EXISTS learning_records (
    id TEXT PRIMARY KEY NOT NULL,
    vocabulary_id TEXT NOT NULL REFERENCES vocabulary(id) ON DELETE CASCADE,
    mode TEXT NOT NULL CHECK (mode IN ('flashcard', 'multiple_choice', 'subjective', 'random', 'wrong_review')),
    is_correct INTEGER NOT NULL CHECK (is_correct IN (0, 1)),
    reviewed_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_learning_records_vocab_id ON learning_records(vocabulary_id);
CREATE INDEX IF NOT EXISTS idx_learning_records_reviewed_at ON learning_records(reviewed_at);

CREATE TABLE IF NOT EXISTS learning_schedules (
    vocabulary_id TEXT PRIMARY KEY NOT NULL REFERENCES vocabulary(id) ON DELETE CASCADE,
    status TEXT NOT NULL CHECK (status IN ('new', 'learning', 'due_for_review', 'mastered')),
    interval_days INTEGER NOT NULL DEFAULT 0 CHECK (interval_days >= 0),
    streak INTEGER NOT NULL DEFAULT 0 CHECK (streak >= 0),
    wrong_count INTEGER NOT NULL DEFAULT 0 CHECK (wrong_count >= 0),
    next_review_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_learning_schedules_next_review ON learning_schedules(next_review_at);

CREATE TABLE IF NOT EXISTS user_settings (
    key TEXT PRIMARY KEY NOT NULL CHECK (length(trim(key)) > 0),
    value_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
";

/// Ordered list of versioned schema migrations applied after Phase 0 bootstrap (`version = 0`).
pub const MIGRATIONS: &[MigrationDef] = &[MigrationDef {
    version: 1,
    name: "phase1_core_schema",
    sql: MIGRATION_V1_SQL,
}];

/// Bootstraps `atlas_schema_migrations` (`version = 0`) if needed and applies all
/// pending migrations atomically inside SQLite transactions.
pub fn run_migrations(conn: &mut Connection) -> AtlasResult<u32> {
    // 1. Ensure Phase 0 migration metadata table and v0 row exist.
    {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| {
                AtlasError::Storage(format!("failed to begin bootstrap transaction: {e}"))
            })?;

        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS atlas_schema_migrations (
                version INTEGER PRIMARY KEY NOT NULL,
                name TEXT NOT NULL,
                applied_at TEXT NOT NULL
            );",
        )
        .map_err(|e| {
            AtlasError::Storage(format!(
                "failed to create atlas_schema_migrations table: {e}"
            ))
        })?;

        let now = format_timestamp(&Utc::now());
        tx.execute(
            "INSERT OR IGNORE INTO atlas_schema_migrations (version, name, applied_at)
             VALUES (?1, ?2, ?3)",
            params![PHASE0_SCHEMA_VERSION, PHASE0_BOOTSTRAP_NAME, now],
        )
        .map_err(|e| AtlasError::Storage(format!("failed to record bootstrap migration: {e}")))?;

        tx.commit().map_err(|e| {
            AtlasError::Storage(format!("failed to commit bootstrap transaction: {e}"))
        })?;
    }

    // 2. Inspect currently applied schema version and guard against future-version DBs.
    let mut current_version: u32 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM atlas_schema_migrations",
            [],
            |row| row.get(0),
        )
        .map_err(|e| AtlasError::Storage(format!("failed to read current schema version: {e}")))?;

    if current_version > LATEST_SCHEMA_VERSION {
        return Err(AtlasError::Storage(format!(
            "database schema version {current_version} is newer than supported version {LATEST_SCHEMA_VERSION}"
        )));
    }

    // 3. Apply each pending migration in its own IMMEDIATE transaction.
    for migration in MIGRATIONS {
        if migration.version <= current_version {
            continue;
        }

        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| {
                AtlasError::Storage(format!(
                    "failed to begin migration v{} ({}): {e}",
                    migration.version, migration.name
                ))
            })?;

        tx.execute_batch(migration.sql).map_err(|e| {
            AtlasError::Storage(format!(
                "failed to apply migration v{} ({}): {e}",
                migration.version, migration.name
            ))
        })?;

        let now = format_timestamp(&Utc::now());
        tx.execute(
            "INSERT INTO atlas_schema_migrations (version, name, applied_at)
             VALUES (?1, ?2, ?3)",
            params![migration.version, migration.name, now],
        )
        .map_err(|e| {
            AtlasError::Storage(format!(
                "failed to record migration v{} ({}): {e}",
                migration.version, migration.name
            ))
        })?;

        tx.commit().map_err(|e| {
            AtlasError::Storage(format!(
                "failed to commit migration v{} ({}): {e}",
                migration.version, migration.name
            ))
        })?;

        current_version = migration.version;
        tracing::info!(
            schema_version = migration.version,
            migration = migration.name,
            "applied SQLite schema migration"
        );
    }

    Ok(current_version)
}
