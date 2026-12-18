//! Local SQLite storage engine with crash-safety pragmas, transactional migrations,
//! scoped connection/transaction helpers, WAL checkpoints, integrity verification,
//! and rollback-safe active-connection restore (spec.md 6.3 & 17.2).

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::backup::Backup;
use rusqlite::{params, Connection, OpenFlags, Transaction, TransactionBehavior};
use uuid::Uuid;

use atlas_core::{AtlasError, AtlasResult};

use crate::migrations::{run_migrations, LATEST_SCHEMA_VERSION};
use crate::traits::{
    BackupMetadata, DatabaseHealth, MigrationInfo, StorageBackend, WalCheckpointStats,
};

/// Configuration target for [`SqliteStorage`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseLocation {
    /// Persistent local file path.
    File(PathBuf),
    /// Ephemeral in-memory SQLite database (primarily for tests).
    InMemory,
}

/// Thread-safe local SQLite storage engine.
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
        if path.to_string_lossy().contains('\0') {
            return Err(AtlasError::PathViolation(
                "database path must not contain NUL bytes".to_owned(),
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

    /// Executes a synchronous closure against the locked SQLite connection.
    pub(crate) fn with_connection<F, R>(&self, f: F) -> AtlasResult<R>
    where
        F: FnOnce(&mut Connection) -> AtlasResult<R>,
    {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| AtlasError::Storage("SQLite connection mutex poisoned".to_owned()))?;
        f(&mut conn)
    }

    /// Executes a closure against the SQLite connection on Tokio's blocking pool.
    pub(crate) async fn with_connection_async<F, R>(&self, f: F) -> AtlasResult<R>
    where
        F: FnOnce(&mut Connection) -> AtlasResult<R> + Send + 'static,
        R: Send + 'static,
    {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.with_connection(f))
            .await
            .map_err(|e| AtlasError::Internal(format!("SQLite blocking task failed: {e}")))?
    }

    /// Runs a synchronous closure inside an `IMMEDIATE` SQLite transaction.
    ///
    /// Commits on `Ok`, and automatically rolls back on `Err`.
    pub fn with_transaction<F, R>(&self, f: F) -> AtlasResult<R>
    where
        F: FnOnce(&Transaction<'_>) -> AtlasResult<R>,
    {
        self.with_connection(|conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| AtlasError::Storage(format!("failed to begin transaction: {e}")))?;
            let result = f(&tx)?;
            tx.commit()
                .map_err(|e| AtlasError::Storage(format!("failed to commit transaction: {e}")))?;
            Ok(result)
        })
    }

    /// Runs a transactional closure asynchronously on Tokio's blocking pool.
    ///
    /// Commits on `Ok`, and automatically rolls back on `Err`.
    pub async fn with_transaction_async<F, R>(&self, f: F) -> AtlasResult<R>
    where
        F: FnOnce(&Transaction<'_>) -> AtlasResult<R> + Send + 'static,
        R: Send + 'static,
    {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.with_transaction(f))
            .await
            .map_err(|e| AtlasError::Internal(format!("SQLite transaction task failed: {e}")))?
    }

    /// Applies Phase 0 bootstrap and all pending Phase 1+ schema migrations synchronously.
    pub fn bootstrap_sync(&self) -> AtlasResult<u32> {
        self.with_connection(run_migrations)
    }

    /// Lists all applied schema migrations in ascending version order.
    pub fn list_migrations_sync(&self) -> AtlasResult<Vec<MigrationInfo>> {
        self.with_connection(|conn| {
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
                let (version, name, applied_raw) = row.map_err(|e| {
                    AtlasError::Storage(format!("failed to decode migration row: {e}"))
                })?;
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
        })
    }

    /// Runs `PRAGMA wal_checkpoint(TRUNCATE)` to flush WAL frames into the main DB file.
    pub fn checkpoint_sync(&self) -> AtlasResult<WalCheckpointStats> {
        self.with_connection(|conn| {
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |row| {
                Ok(WalCheckpointStats {
                    busy: row.get(0)?,
                    log_pages: row.get(1)?,
                    checkpointed_pages: row.get(2)?,
                })
            })
            .map_err(|e| AtlasError::Storage(format!("PRAGMA wal_checkpoint failed: {e}")))
        })
    }

    /// Runs `PRAGMA wal_checkpoint(TRUNCATE)` asynchronously on Tokio's blocking pool.
    pub async fn checkpoint(&self) -> AtlasResult<WalCheckpointStats> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.checkpoint_sync())
            .await
            .map_err(|e| AtlasError::Internal(format!("checkpoint task failed: {e}")))?
    }

    /// Runs `PRAGMA integrity_check` synchronously.
    pub fn integrity_check_sync(&self) -> AtlasResult<bool> {
        self.with_connection(|conn| {
            let result: String = conn
                .query_row("PRAGMA integrity_check;", [], |row| row.get(0))
                .map_err(|e| AtlasError::Storage(format!("PRAGMA integrity_check failed: {e}")))?;
            Ok(result.eq_ignore_ascii_case("ok"))
        })
    }

    /// Collects full SQLite pragma and schema health metadata synchronously.
    pub fn health_check_sync(&self) -> AtlasResult<DatabaseHealth> {
        self.with_connection(|conn| {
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
        })
    }

    /// Creates a consistent local backup using SQLite `VACUUM INTO`.
    pub fn backup_sync(&self, destination: &Path) -> AtlasResult<BackupMetadata> {
        if destination.as_os_str().is_empty() {
            return Err(AtlasError::Validation(
                "backup destination path must not be empty".to_owned(),
            ));
        }
        if destination.to_string_lossy().contains('\0') {
            return Err(AtlasError::PathViolation(
                "backup destination path must not contain NUL bytes".to_owned(),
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

        self.with_connection(|conn| {
            conn.execute("VACUUM INTO ?1", params![dest_str])
                .map_err(|e| AtlasError::Storage(format!("SQLite backup failed: {e}")))?;
            Ok(())
        })?;

        let meta = std::fs::metadata(destination)
            .map_err(|e| AtlasError::io("reading backup file metadata", e))?;

        Ok(BackupMetadata {
            path: destination.to_path_buf(),
            created_at: Utc::now(),
            size_bytes: meta.len(),
            schema_version: health.schema_version,
        })
    }

    /// Restores the database from `source` with read-only pre-verification, active
    /// connection swap, automatic schema migration, and rollback on failure.
    pub fn restore_sync(&self, source: &Path) -> AtlasResult<()> {
        if source.as_os_str().is_empty() {
            return Err(AtlasError::Validation(
                "backup source path must not be empty".to_owned(),
            ));
        }
        if source.to_string_lossy().contains('\0') {
            return Err(AtlasError::PathViolation(
                "backup source path must not contain NUL bytes".to_owned(),
            ));
        }
        if !source.exists() {
            return Err(AtlasError::NotFound {
                entity: "Backup".to_owned(),
                id: source.display().to_string(),
            });
        }

        // 1. Pre-verify backup read-only before mutating active storage.
        verify_backup_file_readonly(source)?;

        match &self.location {
            DatabaseLocation::File(db_path) => self.restore_file_backed(db_path, source),
            DatabaseLocation::InMemory => self.restore_in_memory(source),
        }
    }

    fn restore_file_backed(&self, db_path: &Path, source: &Path) -> AtlasResult<()> {
        // Prevent restoring a database onto itself.
        if let (Ok(canon_db), Ok(canon_src)) = (
            std::fs::canonicalize(db_path),
            std::fs::canonicalize(source),
        ) {
            if canon_db == canon_src {
                return Err(AtlasError::Validation(
                    "cannot restore database from its own active file".to_owned(),
                ));
            }
        }

        let parent = db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let rollback_path = parent.join(format!(".atlas-restore-rollback-{}.db", Uuid::new_v4()));
        let staging_path = parent.join(format!(".atlas-restore-staging-{}.db", Uuid::new_v4()));

        let mut guard = self
            .conn
            .lock()
            .map_err(|_| AtlasError::Storage("SQLite connection mutex poisoned".to_owned()))?;

        // 2. Checkpoint and try to snapshot current DB via VACUUM INTO.
        // If the active DB is corrupted, VACUUM INTO may fail; fall back to raw file copy
        // after closing handles so recovery is never blocked (spec.md 6.3/17.2).
        let _ = guard.query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |row| {
            row.get::<_, i64>(0)
        });
        let rollback_str = rollback_path.to_str().ok_or_else(|| {
            AtlasError::Validation("rollback path must be valid UTF-8".to_owned())
        })?;
        let vacuum_snapshot_ok = guard
            .execute("VACUUM INTO ?1", params![rollback_str])
            .is_ok();

        // 3. Copy verified source into same-directory staging file before closing handles.
        if let Err(err) = std::fs::copy(source, &staging_path) {
            let _ = std::fs::remove_file(&rollback_path);
            return Err(AtlasError::io("staging backup file for restore", err));
        }

        // 4. Close active connection handles (essential on Windows before file swap).
        let sentinel = Connection::open_in_memory().map_err(|e| {
            let _ = std::fs::remove_file(&staging_path);
            let _ = std::fs::remove_file(&rollback_path);
            AtlasError::Storage(format!(
                "failed to allocate temporary sentinel connection: {e}"
            ))
        })?;
        let old_conn = std::mem::replace(&mut *guard, sentinel);
        drop(old_conn);

        if !vacuum_snapshot_ok && db_path.exists() {
            if let Err(copy_err) = std::fs::copy(db_path, &rollback_path) {
                tracing::warn!(
                    error = %copy_err,
                    "raw rollback copy failed while recovering corrupt database"
                );
            }
        }

        // 5. Perform file replacement, reopen with safety pragmas, migrate, and integrity-check.
        let restore_attempt = (|| -> AtlasResult<Connection> {
            remove_wal_sidecars(db_path);
            replace_file_atomically(&staging_path, db_path)?;

            let mut reopened = Connection::open(db_path).map_err(|e| {
                AtlasError::Storage(format!("failed to reopen restored database: {e}"))
            })?;
            apply_safety_pragmas(&reopened, false)?;
            run_migrations(&mut reopened)?;

            let integrity: String = reopened
                .query_row("PRAGMA integrity_check;", [], |row| row.get(0))
                .map_err(|e| {
                    AtlasError::Storage(format!("post-restore integrity check failed: {e}"))
                })?;
            if !integrity.eq_ignore_ascii_case("ok") {
                return Err(AtlasError::Storage(format!(
                    "restored database failed integrity check: {integrity}"
                )));
            }
            Ok(reopened)
        })();

        match restore_attempt {
            Ok(new_conn) => {
                *guard = new_conn;
                let _ = std::fs::remove_file(&rollback_path);
                let _ = std::fs::remove_file(&staging_path);
                tracing::info!("SQLite database restored and verified");
                Ok(())
            }
            Err(restore_err) => {
                // Roll back to pre-restore snapshot so active storage stays intact.
                let _ = std::fs::remove_file(&staging_path);
                remove_wal_sidecars(db_path);
                if let Err(rb_fs_err) = replace_file_atomically(&rollback_path, db_path) {
                    tracing::error!(
                        error = %rb_fs_err,
                        "failed to restore rollback file after failed DB restore"
                    );
                } else if let Ok(restored_orig) = Connection::open(db_path) {
                    if apply_safety_pragmas(&restored_orig, false).is_ok() {
                        *guard = restored_orig;
                    }
                }
                let _ = std::fs::remove_file(&rollback_path);
                Err(restore_err)
            }
        }
    }

    fn restore_in_memory(&self, source: &Path) -> AtlasResult<()> {
        let mut guard = self
            .conn
            .lock()
            .map_err(|_| AtlasError::Storage("SQLite connection mutex poisoned".to_owned()))?;

        // Build and verify a fresh in-memory connection first; swap only on full success.
        let src_conn = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| {
                AtlasError::Storage(format!("failed to open backup for in-memory restore: {e}"))
            })?;
        let mut fresh = Connection::open_in_memory().map_err(|e| {
            AtlasError::Storage(format!("failed to allocate target in-memory DB: {e}"))
        })?;
        {
            let backup = Backup::new(&src_conn, &mut fresh).map_err(|e| {
                AtlasError::Storage(format!("failed to initialize SQLite backup API: {e}"))
            })?;
            backup
                .run_to_completion(100, Duration::from_millis(5), None)
                .map_err(|e| {
                    AtlasError::Storage(format!("failed to copy backup into memory: {e}"))
                })?;
        }
        apply_safety_pragmas(&fresh, true)?;
        run_migrations(&mut fresh)?;

        let integrity: String = fresh
            .query_row("PRAGMA integrity_check;", [], |row| row.get(0))
            .map_err(|e| {
                AtlasError::Storage(format!("post-restore integrity check failed: {e}"))
            })?;
        if !integrity.eq_ignore_ascii_case("ok") {
            return Err(AtlasError::Storage(format!(
                "restored in-memory database failed integrity check: {integrity}"
            )));
        }

        *guard = fresh;
        Ok(())
    }
}

fn verify_backup_file_readonly(source: &Path) -> AtlasResult<()> {
    let verify_conn = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| AtlasError::Storage(format!("failed to open backup for verification: {e}")))?;

    let integrity: String = verify_conn
        .query_row("PRAGMA integrity_check;", [], |row| row.get(0))
        .map_err(|e| AtlasError::Storage(format!("backup integrity check failed: {e}")))?;
    if !integrity.eq_ignore_ascii_case("ok") {
        return Err(AtlasError::Storage(format!(
            "backup failed integrity check: {integrity}"
        )));
    }

    let has_migrations: i64 = verify_conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'atlas_schema_migrations'",
            [],
            |row| row.get(0),
        )
        .map_err(|e| AtlasError::Storage(format!("failed to inspect backup schema table: {e}")))?;
    if has_migrations == 0 {
        return Err(AtlasError::Storage(
            "backup is missing atlas_schema_migrations table".to_owned(),
        ));
    }

    let version: i64 = verify_conn
        .query_row(
            "SELECT COALESCE(MAX(version), -1) FROM atlas_schema_migrations",
            [],
            |row| row.get(0),
        )
        .map_err(|e| AtlasError::Storage(format!("failed to read backup schema version: {e}")))?;
    if version < 0 || version > i64::from(LATEST_SCHEMA_VERSION) {
        return Err(AtlasError::Storage(format!(
            "backup schema version {version} is unsupported (expected 0..={LATEST_SCHEMA_VERSION})"
        )));
    }

    Ok(())
}

fn remove_wal_sidecars(db_path: &Path) {
    let mut wal = db_path.as_os_str().to_os_string();
    wal.push("-wal");
    let _ = std::fs::remove_file(PathBuf::from(wal));

    let mut shm = db_path.as_os_str().to_os_string();
    shm.push("-shm");
    let _ = std::fs::remove_file(PathBuf::from(shm));
}

fn replace_file_atomically(staged: &Path, target: &Path) -> AtlasResult<()> {
    if std::fs::rename(staged, target).is_ok() {
        return Ok(());
    }
    // Windows does not allow rename over an existing file; swap via temporary slot.
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let displaced = parent.join(format!(".atlas-displaced-{}.db", Uuid::new_v4()));

    if target.exists() {
        std::fs::rename(target, &displaced)
            .map_err(|e| AtlasError::io("moving existing DB aside during restore", e))?;
    }
    match std::fs::rename(staged, target) {
        Ok(()) => {
            let _ = std::fs::remove_file(&displaced);
            Ok(())
        }
        Err(err) => {
            if displaced.exists() {
                let _ = std::fs::rename(&displaced, target);
            }
            Err(AtlasError::io("swapping restored database into place", err))
        }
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
        tokio::task::spawn_blocking(move || this.bootstrap_sync().map(|_| ()))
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
        let this = self.clone();
        let src = source.to_path_buf();
        tokio::task::spawn_blocking(move || this.restore_sync(&src))
            .await
            .map_err(|e| AtlasError::Internal(format!("restore task failed: {e}")))?
    }
}
