//! Atlas Storage — local SQLite engine, versioned migrations, metadata/content/graph/media/vocab
//! stores, and rollback-safe backup/restore.

pub mod codec;
pub mod database;
pub mod entities;
pub mod graph_index_store;
pub mod media_vocab_store;
pub mod migrations;
pub mod module;
pub mod traits;

pub use database::{DatabaseLocation, SqliteStorage};
pub use entities::{
    CollectionItemRecord, CollectionRecord, EdgeRecord, FileRecord, IndexJobRecord, LearningRecord,
    LearningScheduleRecord, NodeRecord, NodeTagRecord, SoundRecord, TagRecord, UserSettingRecord,
    VocabularyDeckRecord, VocabularyRecord,
};
pub use media_vocab_store::{SoundStore, VocabularyStore};
pub use migrations::{
    MigrationDef, LATEST_SCHEMA_VERSION, MIGRATIONS, PHASE0_BOOTSTRAP_NAME, PHASE0_SCHEMA_VERSION,
};
pub use module::StorageModule;
pub use traits::{
    BackupMetadata, ContentStore, DatabaseHealth, GraphStore, IndexJobStore, MetadataStore,
    MigrationInfo, StorageBackend, WalCheckpointStats,
};

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use chrono::Utc;

    use atlas_core::{AppConfig, AppState, FileId, ModuleHealth, ModuleId};

    use super::*;

    #[tokio::test]
    async fn file_backed_sqlite_migrates_idempotently_with_wal_backup_and_real_restore() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("nested").join("atlas.db");
        let backup_path = dir.path().join("backups").join("atlas-backup.db");

        let storage = SqliteStorage::open(&db_path).expect("open file sqlite");
        storage.initialize().await.expect("first migrate");
        storage
            .initialize()
            .await
            .expect("idempotent second migrate");

        let health = storage.health_check().await.expect("health check");
        assert_eq!(health.schema_version, LATEST_SCHEMA_VERSION);
        assert!(health.foreign_keys_enabled);
        assert!(health.integrity_ok);
        assert_eq!(health.journal_mode.to_lowercase(), "wal");

        let migrations = storage.list_migrations_sync().expect("list migrations");
        assert_eq!(migrations.len(), 2);
        assert_eq!(migrations[0].name, PHASE0_BOOTSTRAP_NAME);
        assert_eq!(migrations[1].version, LATEST_SCHEMA_VERSION);

        // Insert a file before backup
        let original_file = FileRecord {
            id: FileId::new(),
            path: PathBuf::from("/docs/before-backup.md"),
            name: "before-backup.md".to_owned(),
            extension: Some("md".to_owned()),
            size_bytes: 128,
            content_hash: Some("abc123".to_owned()),
            modified_at: Some(Utc::now()),
            indexed_at: Some(Utc::now()),
            is_missing: false,
        };
        storage
            .upsert_file(&original_file)
            .await
            .expect("insert original file");

        let checkpoint = storage.checkpoint().await.expect("wal checkpoint");
        assert_eq!(checkpoint.busy, 0);

        let backup = storage.backup(&backup_path).await.expect("create backup");
        assert!(backup.size_bytes > 0);
        assert_eq!(backup.schema_version, LATEST_SCHEMA_VERSION);
        assert!(backup_path.exists());

        // Mutate DB after backup: insert second file and delete original
        let extra_file = FileRecord {
            id: FileId::new(),
            path: PathBuf::from("/docs/after-backup.md"),
            name: "after-backup.md".to_owned(),
            extension: Some("md".to_owned()),
            size_bytes: 256,
            content_hash: None,
            modified_at: None,
            indexed_at: None,
            is_missing: false,
        };
        storage
            .upsert_file(&extra_file)
            .await
            .expect("insert extra file");
        storage
            .delete_file(original_file.id)
            .await
            .expect("delete original file");
        assert!(storage
            .get_file(original_file.id)
            .await
            .expect("get")
            .is_none());

        // Real restore swaps active connection back to pre-mutation snapshot!
        storage.restore(&backup_path).await.expect("restore backup");
        let restored_original = storage
            .get_file(original_file.id)
            .await
            .expect("get restored original");
        assert!(restored_original.is_some());
        assert!(storage
            .get_file(extra_file.id)
            .await
            .expect("get extra after restore")
            .is_none());

        // Missing or self-target restore fails cleanly without corrupting active DB
        assert!(storage
            .restore(&dir.path().join("does-not-exist.db"))
            .await
            .is_err());
        assert!(storage.restore(&db_path).await.is_err());
        assert!(storage.integrity_check().await.expect("still healthy"));
    }

    #[tokio::test]
    async fn storage_module_integrates_with_app_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = AppConfig::for_data_dir(dir.path());
        let state = AppState::new(cfg.clone()).expect("app state");

        state
            .register_module(Box::new(StorageModule::new()))
            .await
            .expect("register storage");

        let results = state.start().await.expect("start app");
        assert_eq!(results.len(), 1);
        assert!(results[0].1.is_ok());
        assert_eq!(
            state.module_status(&ModuleId::Storage).await,
            Some(ModuleHealth::Running)
        );
        assert!(cfg.database_path.exists());

        state
            .shutdown(Duration::from_secs(2))
            .await
            .expect("shutdown app");
        assert_eq!(
            state.module_status(&ModuleId::Storage).await,
            Some(ModuleHealth::Stopped)
        );
    }

    #[tokio::test]
    async fn in_memory_storage_passes_integrity_check() {
        let storage = SqliteStorage::open_in_memory().expect("in memory");
        storage.initialize().await.expect("init");
        assert!(storage.integrity_check().await.expect("integrity"));
        assert_eq!(
            storage.current_schema_version().await.expect("version"),
            LATEST_SCHEMA_VERSION
        );
    }
}
