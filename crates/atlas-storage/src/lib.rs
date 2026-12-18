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

    #[tokio::test]
    async fn join_table_inserts_enforce_foreign_keys_and_are_idempotent() {
        use atlas_core::{AtlasError, CollectionId, NodeId, TagId};

        let storage = SqliteStorage::open_in_memory().expect("in memory");
        storage.initialize().await.expect("init");

        let missing_collection = CollectionId::new();
        let missing_node = NodeId::new();
        let missing_tag = TagId::new();

        // Missing parent FKs MUST fail instead of being silently ignored
        assert!(matches!(
            storage
                .add_collection_item(missing_collection, missing_node)
                .await,
            Err(AtlasError::Storage(_))
        ));
        assert!(matches!(
            storage.attach_tag(missing_node, missing_tag).await,
            Err(AtlasError::Storage(_))
        ));

        // Valid parents succeed and duplicate inserts remain idempotent
        let now = Utc::now();
        let collection = CollectionRecord {
            id: CollectionId::new(),
            name: "Reading".to_owned(),
            description: None,
            created_at: now,
        };
        let node = NodeRecord {
            id: NodeId::new(),
            kind: "note".to_owned(),
            title: "Rust Ownership".to_owned(),
            file_id: None,
            created_at: now,
            updated_at: now,
        };
        let tag = TagRecord {
            id: TagId::new(),
            name: "rust".to_owned(),
            color: None,
            created_at: now,
        };

        storage
            .upsert_collection(&collection)
            .await
            .expect("upsert collection");
        storage.upsert_node(&node).await.expect("upsert node");
        storage.upsert_tag(&tag).await.expect("upsert tag");

        // Partially valid FK still fails
        assert!(matches!(
            storage
                .add_collection_item(collection.id, missing_node)
                .await,
            Err(AtlasError::Storage(_))
        ));
        assert!(matches!(
            storage.attach_tag(node.id, missing_tag).await,
            Err(AtlasError::Storage(_))
        ));

        // Duplicate valid joins succeed idempotently
        storage
            .add_collection_item(collection.id, node.id)
            .await
            .expect("first add collection item");
        storage
            .add_collection_item(collection.id, node.id)
            .await
            .expect("duplicate add collection item");
        assert_eq!(
            storage
                .list_collection_nodes(collection.id)
                .await
                .expect("list collection nodes"),
            vec![node.id]
        );

        storage
            .attach_tag(node.id, tag.id)
            .await
            .expect("first attach tag");
        storage
            .attach_tag(node.id, tag.id)
            .await
            .expect("duplicate attach tag");
        assert_eq!(
            storage
                .tags_for_node(node.id)
                .await
                .expect("tags for node")
                .len(),
            1
        );
    }
}
