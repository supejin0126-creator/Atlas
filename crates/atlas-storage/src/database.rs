//! Phase 0 SQLite bootstrapper with crash-safety pragmas, transactional schema
//! metadata initialization, integrity checks, and non-blocking async execution.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OpenFlags};

use atlas_core::{AtlasError, AtlasResult};

use crate::traits::{BackupMetadata, DatabaseHealth, MigrationInfo, StorageBackend};

/// Phase 0 bootstrap schema version.
pub const PHASE0_SCHEMA_VERSION: u32 = 0;

/// Phase 0 bootstrap migration name.
pub const PHASE0_BOOTSTRAP_NAME: &str = "phase0_bootstrap";

/// Configuration target for [`SqliteStorage`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseLocation {
    /// Persistent local file path.
    File(PathBuf),
    /// Ephemeral in-memory SQLite database (primarily for tests).
    InMemory,
}

/// Thread-safe local SQLite storage bootstrapper.
///
/// Blocking SQLite calls are offloaded to Tokio's blocking thread pool via
/// [`tokio::task::spawn_blocking`] so async and UI threads are never blocked.
#[derive(Clone)]
pub struct SqliteStorage {
    location: DatabaseLocation,
    conn: Arc<Mutex<Connection>>,
}

impl fmt::Debug for SqliteStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqliteStorage")
            .field("location", &self.location)
            .finish()
    }
}

impl SqliteStorage {
    /// Opens (or creates) a local file-backed SQLite database and applies safety pragmas.
    pub fn open(path: impl Into<PathBuf>) -> AtlasResult<Self> {
        let path = path.into();
        if path.as_os_str().is_empty() {
            return Err(AtlasError::Config(
                "database path must not be empty".to_owned(),
            ));
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| AtlasError::io("creating SQLite database directory", e))?;
            }
        }
        let conn = Connection::open(&path)
            .map_err(|e| AtlasError::Storage(format!("failed to open SQLite database: {e}")))?;
        apply_safety_pragmas(&conn, false)?;
        Ok(Self {
            location: DatabaseLocation::File(path),
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Opens an in-memory SQLite database with safety pragmas enabled.
    pub fn open_in_memory() -> AtlasResult<Self> {
        let conn = Connection::open_in_memory().map_err(|e| {
            AtlasError::Storage(format!("failed to open in-memory SQLite database: {e}"))
        })?;
        apply_safety_pragmas(&conn, true)?;
        Ok(Self {
            location: DatabaseLocation::InMemory,
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Returns the database location descriptor.
    #[must_use]
    pub fn location(&self) -> &DatabaseLocation {
        &self.location
    }

    /// Runs the idempotent Phase 0 transactional schema bootstrap synchronously.
    pub fn bootstrap_sync(&self) -> AtlasResult<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| AtlasError::Storage("SQLite connection mutex poisoned".to_owned()))?;
        let tx = conn.transaction().map_err(|e| {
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

        let now = Utc::now().to_rfc3339();
        tx.execute(
            "INSERT OR IGNORE INTO atlas_schema_migrations (version, name, applied_at)
             VALUES (?1, ?2, ?3)",
            params![PHASE0_SCHEMA_VERSION, PHASE0_BOOTSTRAP_NAME, now],
        )
        .map_err(|e| AtlasError::Storage(format!("failed to record bootstrap migration: {e}")))?;

        tx.commit().map_err(|e| {
            AtlasError::Storage(format!("failed to commit bootstrap transaction: {e}"))
        })?;

        tracing::info!(
            schema_version = PHASE0_SCHEMA_VERSION,
            "SQLite storage bootstrap complete"
        );
        Ok(())
    }

    /// Lists all applied schema migrations in ascending version order.
    pub fn list_migrations_sync(&self) -> AtlasResult<Vec<MigrationInfo>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| AtlasError::Storage("SQLite connection mutex poisoned".to_owned()))?;
        let mut stmt = conn
            .prepare(
                "SELECT version, name, applied_at
                 FROM atlas_schema_migrations
                 ORDER BY version ASC",
            )
            .map_err(|e| AtlasError::Storage(format!("failed to query migrations: {e}")))?;

        let rows = stmt
            .query_map([], |row| {
                let version: u32 = row.get(0)?;
                let name: String = row.get(1)?;
                let applied_raw: String = row.get(2)?;
                Ok((version, name, applied_raw))
            })
            .map_err(|e| AtlasError::Storage(format!("failed to read migration rows: {e}")))?;

        let mut migrations = Vec::new();
        for row in rows {
            let (version, name, applied_raw) = row
                .map_err(|e| AtlasError::Storage(format!("failed to decode migration row: {e}")))?;
            let applied_at = DateTime::parse_from_rfc3339(&applied_raw)
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|e| {
                    AtlasError::Storage(format!("corrupt migration timestamp in DB: {e}"))
                })?;
            migrations.push(MigrationInfo {
                version,
                name,
                applied_at,
            });
        }
        Ok(migrations)
    }

    /// Runs `PRAGMA integrity_check` synchronously.
    pub fn integrity_check_sync(&self) -> AtlasResult<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| AtlasError::Storage("SQLite connection mutex poisoned".to_owned()))?;
        let result: String = conn
            .query_row("PRAGMA integrity_check;", [], |row| row.get(0))
            .map_err(|e| AtlasError::Storage(format!("PRAGMA integrity_check failed: {e}")))?;
        Ok(result.eq_ignore_ascii_case("ok"))
    }

    /// Collects full SQLite pragma and schema health metadata synchronously.
    pub fn health_check_sync(&self) -> AtlasResult<DatabaseHealth> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| AtlasError::Storage("SQLite connection mutex poisoned".to_owned()))?;

        let journal_mode: String = conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
            .map_err(|e| AtlasError::Storage(format!("PRAGMA journal_mode failed: {e}")))?;

        let fk: i64 = conn
            .query_row("PRAGMA foreign_keys;", [], |row| row.get(0))
            .map_err(|e| AtlasError::Storage(format!("PRAGMA foreign_keys failed: {e}")))?;

        let integrity: String = conn
            .query_row("PRAGMA integrity_check;", [], |row| row.get(0))
            .map_err(|e| AtlasError::Storage(format!("PRAGMA integrity_check failed: {e}")))?;

        let has_migrations_table: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'atlas_schema_migrations'",
                [],
                |row| row.get(0),
            )
            .map_err(|e| {
                AtlasError::Storage(format!("failed to inspect sqlite_master: {e}"))
            })?;

        let schema_version: u32 = if has_migrations_table > 0 {
            conn.query_row(
                "SELECT COALESCE(MAX(version), 0) FROM atlas_schema_migrations",
                [],
                |row| row.get(0),
            )
            .map_err(|e| {
                AtlasError::Storage(format!("failed to query atlas_schema_migrations: {e}"))
            })?
        } else {
            0
        };

        Ok(DatabaseHealth {
            schema_version,
            journal_mode,
            foreign_keys_enabled: fk == 1,
            integrity_ok: integrity.eq_ignore_ascii_case("ok"),
        })
    }

    /// Creates a consistent backup using SQLite `VACUUM INTO` (Phase 0 safe snapshot).
    pub fn backup_sync(&self, destination: &Path) -> AtlasResult<BackupMetadata> {
        if destination.as_os_str().is_empty() {
            return Err(AtlasError::Validation(
                "backup destination path must not be empty".to_owned(),
            ));
        }
        if destination.exists() {
            return Err(AtlasError::AlreadyExists {
                entity: "Backup".to_owned(),
                id: destination.display().to_string(),
            });
        }
        if let Some(parent) = destination.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| AtlasError::io("creating backup destination directory", e))?;
            }
        }

        let health = self.health_check_sync()?;
        if !health.integrity_ok {
            return Err(AtlasError::Storage(
                "refusing to back up SQLite database that failed integrity_check".to_owned(),
            ));
        }
        let dest_str = destination.to_str().ok_or_else(|| {
            AtlasError::Validation("backup destination must be valid UTF-8".to_owned())
        })?;

        {
            let conn = self
                .conn
                .lock()
                .map_err(|_| AtlasError::Storage("SQLite connection mutex poisoned".to_owned()))?;
            conn.execute("VACUUM INTO ?1", params![dest_str])
                .map_err(|e| AtlasError::Storage(format!("SQLite backup failed: {e}")))?;
        }

        let meta = std::fs::metadata(destination)
            .map_err(|e| AtlasError::io("reading backup file metadata", e))?;

        Ok(BackupMetadata {
            path: destination.to_path_buf(),
            created_at: Utc::now(),
            size_bytes: meta.len(),
            schema_version: health.schema_version,
        })
    }
}

fn apply_safety_pragmas(conn: &Connection, in_memory: bool) -> AtlasResult<()> {
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|e| AtlasError::Storage(format!("failed to enable foreign_keys: {e}")))?;
    conn.pragma_update(None, "busy_timeout", 5000_i64)
        .map_err(|e| AtlasError::Storage(format!("failed to set busy_timeout: {e}")))?;
    if !in_memory {
        let _: String = conn
            .query_row("PRAGMA journal_mode = WAL;", [], |row| row.get(0))
            .map_err(|e| AtlasError::Storage(format!("failed to enable WAL mode: {e}")))?;
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(|e| AtlasError::Storage(format!("failed to set synchronous=FULL: {e}")))?;
    }
    Ok(())
}

#[async_trait]
impl StorageBackend for SqliteStorage {
    async fn initialize(&self) -> AtlasResult<()> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.bootstrap_sync())
            .await
            .map_err(|e| AtlasError::Internal(format!("storage init task failed: {e}")))?
    }

    async fn current_schema_version(&self) -> AtlasResult<u32> {
        let health = self.health_check().await?;
        Ok(health.schema_version)
    }

    async fn integrity_check(&self) -> AtlasResult<bool> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.integrity_check_sync())
            .await
            .map_err(|e| AtlasError::Internal(format!("integrity check task failed: {e}")))?
    }

    async fn health_check(&self) -> AtlasResult<DatabaseHealth> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.health_check_sync())
            .await
            .map_err(|e| AtlasError::Internal(format!("health check task failed: {e}")))?
    }

    async fn backup(&self, destination: &Path) -> AtlasResult<BackupMetadata> {
        let this = self.clone();
        let dest = destination.to_path_buf();
        tokio::task::spawn_blocking(move || this.backup_sync(&dest))
            .await
            .map_err(|e| AtlasError::Internal(format!("backup task failed: {e}")))?
    }

    async fn restore(&self, source: &Path) -> AtlasResult<()> {
        // Full restore workflow with active connection swap is implemented in Phase 1.
        // In Phase 0 we verify existence and SQLite integrity on the blocking pool.
        let src = source.to_path_buf();
        tokio::task::spawn_blocking(move || {
            if !src.exists() {
                return Err(AtlasError::NotFound {
                    entity: "Backup".to_owned(),
                    id: src.display().to_string(),
                });
            }
            let verify_conn = Connection::open_with_flags(&src, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|e| {
                AtlasError::Storage(format!("failed to open backup for verification: {e}"))
            })?;
            let result: String = verify_conn
                .query_row("PRAGMA integrity_check;", [], |row| row.get(0))
                .map_err(|e| AtlasError::Storage(format!("backup integrity check failed: {e}")))?;
            if !result.eq_ignore_ascii_case("ok") {
                return Err(AtlasError::Storage(format!(
                    "backup failed integrity check: {result}"
                )));
            }
            Ok(())
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("restore verification task failed: {e}")))?
    }
}
