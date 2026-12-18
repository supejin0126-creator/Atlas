//! Atlas Storage — local SQLite bootstrapper, entity contracts, and repository traits.

pub mod database;
pub mod entities;
pub mod module;
pub mod traits;

pub use database::{DatabaseLocation, SqliteStorage, PHASE0_BOOTSTRAP_NAME, PHASE0_SCHEMA_VERSION};
pub use entities::{
    CollectionRecord, EdgeRecord, FileRecord, IndexJobRecord, LearningRecord,
    LearningScheduleRecord, NodeRecord, NodeTagRecord, SoundRecord, TagRecord, UserSettingRecord,
    VocabularyDeckRecord, VocabularyRecord,
};
pub use module::StorageModule;
pub use traits::{
    BackupMetadata, ContentStore, DatabaseHealth, MetadataStore, MigrationInfo, StorageBackend,
};

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atlas_core::{AppConfig, AppState, ModuleHealth, ModuleId};

    use super::*;

    #[tokio::test]
    async fn file_backed_sqlite_bootstraps_idempotently_with_wal_and_backup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("nested").join("atlas.db");
        let backup_path = dir.path().join("backups").join("atlas-backup.db");

        let storage = SqliteStorage::open(&db_path).expect("open file sqlite");
        storage.initialize().await.expect("first bootstrap");
        storage
            .initialize()
            .await
            .expect("idempotent second bootstrap");

        let health = storage.health_check().await.expect("health check");
        assert_eq!(health.schema_version, PHASE0_SCHEMA_VERSION);
        assert!(health.foreign_keys_enabled);
        assert!(health.integrity_ok);
        assert_eq!(health.journal_mode.to_lowercase(), "wal");

        let migrations = storage.list_migrations_sync().expect("list migrations");
        assert_eq!(migrations.len(), 1);
        assert_eq!(migrations[0].name, PHASE0_BOOTSTRAP_NAME);

        let backup = storage.backup(&backup_path).await.expect("create backup");
        assert!(backup.size_bytes > 0);
        assert!(backup_path.exists());

        // Restoring/verifying valid backup succeeds; missing backup fails cleanly
        storage.restore(&backup_path).await.expect("verify backup");
        assert!(storage
            .restore(&dir.path().join("does-not-exist.db"))
            .await
            .is_err());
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
            PHASE0_SCHEMA_VERSION
        );
    }
}
