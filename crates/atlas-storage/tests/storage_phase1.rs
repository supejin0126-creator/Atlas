//! Phase 1 integration tests for `atlas-storage`.
//!
//! Covers:
//! - Phase 0 -> Phase 1 transactional migration upgrade & idempotency
//! - All 13 spec.md Section 6.2 entities CRUD, validation, and FK/CHECK constraints
//! - Extracted content store lifecycle & FK cascading
//! - Explicit transaction rollback and batch atomicity
//! - Real backup -> mutate -> restore roundtrip & corrupt-backup rollback safety
//! - Concurrent Tokio async operations on shared `SqliteStorage`

use std::path::PathBuf;

use chrono::{Duration as ChronoDuration, Utc};
use rusqlite::{params, Connection};

use atlas_core::{
    AtlasError, CollectionId, EdgeId, FileId, IndexJobId, LearningRecordId, NodeId, SoundId, TagId,
    VocabularyDeckId, VocabularyId,
};
use atlas_storage::{
    CollectionRecord, ContentStore, EdgeRecord, FileRecord, GraphStore, IndexJobRecord,
    IndexJobStore, LearningRecord, LearningScheduleRecord, MetadataStore, NodeRecord, SoundRecord,
    SoundStore, SqliteStorage, StorageBackend, TagRecord, UserSettingRecord, VocabularyDeckRecord,
    VocabularyRecord, VocabularyStore, LATEST_SCHEMA_VERSION, PHASE0_BOOTSTRAP_NAME,
    PHASE0_SCHEMA_VERSION,
};

fn sample_file(path: &str, name: &str) -> FileRecord {
    let now = Utc::now();
    FileRecord {
        id: FileId::new(),
        path: PathBuf::from(path),
        name: name.to_owned(),
        extension: Some("md".to_owned()),
        size_bytes: 2048,
        content_hash: Some("abc123def456".to_owned()),
        modified_at: Some(now),
        indexed_at: Some(now),
        is_missing: false,
    }
}

fn sample_sound(
    name: &str,
    path: &str,
    category: Option<&str>,
    shortcut: Option<&str>,
) -> SoundRecord {
    SoundRecord {
        id: SoundId::new(),
        name: name.to_owned(),
        file_path: PathBuf::from(path),
        is_copied_to_library: true,
        size_bytes: 65_536,
        duration_ms: Some(1_500),
        category: category.map(str::to_owned),
        description: Some("sample audio clip".to_owned()),
        is_favorite: false,
        shortcut: shortcut.map(str::to_owned),
        registered_at: Utc::now(),
    }
}

#[tokio::test]
async fn upgrades_phase0_database_smoothly_to_phase1_and_is_idempotent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("phase0-legacy.db");

    // Simulate a Phase 0 database with only `atlas_schema_migrations` version = 0.
    {
        let conn = Connection::open(&db_path).expect("open raw phase0 sqlite");
        conn.execute_batch(
            "CREATE TABLE atlas_schema_migrations (
                version INTEGER PRIMARY KEY NOT NULL,
                name TEXT NOT NULL,
                applied_at TEXT NOT NULL
            );",
        )
        .expect("create phase0 migrations table");
        conn.execute(
            "INSERT INTO atlas_schema_migrations (version, name, applied_at)
             VALUES (?1, ?2, ?3)",
            params![
                PHASE0_SCHEMA_VERSION,
                PHASE0_BOOTSTRAP_NAME,
                Utc::now().to_rfc3339()
            ],
        )
        .expect("insert v0 row");
    }

    let storage = SqliteStorage::open(&db_path).expect("open via SqliteStorage");
    storage.initialize().await.expect("upgrade v0 -> v1");
    storage
        .initialize()
        .await
        .expect("second initialize is idempotent");

    let health = storage.health_check().await.expect("health check");
    assert_eq!(health.schema_version, LATEST_SCHEMA_VERSION);
    assert!(health.foreign_keys_enabled);
    assert!(health.integrity_ok);
    assert_eq!(health.journal_mode.to_lowercase(), "wal");

    let migrations = storage.list_migrations_sync().expect("list migrations");
    assert_eq!(migrations.len(), 2);
    assert_eq!(migrations[0].version, PHASE0_SCHEMA_VERSION);
    assert_eq!(migrations[0].name, PHASE0_BOOTSTRAP_NAME);
    assert_eq!(migrations[1].version, LATEST_SCHEMA_VERSION);
    assert_eq!(migrations[1].name, "phase1_core_schema");
}

#[tokio::test]
async fn metadata_graph_index_job_and_content_store_crud_and_constraints() {
    let storage = SqliteStorage::open_in_memory().expect("in-memory sqlite");
    storage.initialize().await.expect("init");

    // 1. File + ContentStore
    let file = sample_file("/workspace/notes/architecture.md", "architecture.md");
    storage.upsert_file(&file).await.expect("upsert file");
    assert_eq!(
        storage.get_file(file.id).await.expect("get file"),
        Some(file.clone())
    );
    assert_eq!(
        storage
            .get_file_by_path(&file.path)
            .await
            .expect("get by path"),
        Some(file.clone())
    );

    storage
        .put_extracted_text(file.id, "Atlas Local-First Architecture")
        .await
        .expect("put extracted text");
    assert_eq!(
        storage
            .get_extracted_text(file.id)
            .await
            .expect("get extracted text"),
        Some("Atlas Local-First Architecture".to_owned())
    );
    storage
        .put_extracted_text(file.id, "Updated Architecture Text")
        .await
        .expect("overwrite extracted text");
    assert_eq!(
        storage
            .get_extracted_text(file.id)
            .await
            .expect("get updated text"),
        Some("Updated Architecture Text".to_owned())
    );

    storage
        .mark_file_missing(file.id)
        .await
        .expect("mark missing");
    assert_eq!(
        storage.list_files(false).await.expect("list active").len(),
        0
    );
    let all_files = storage.list_files(true).await.expect("list all");
    assert_eq!(all_files.len(), 1);
    assert!(all_files[0].is_missing);

    // 2. Nodes, Edges, Tags, NodeTags, Collections
    let now = Utc::now();
    let node_a = NodeRecord {
        id: NodeId::new(),
        kind: "file".to_owned(),
        title: "Architecture".to_owned(),
        file_id: Some(file.id),
        created_at: now,
        updated_at: now,
    };
    let node_b = NodeRecord {
        id: NodeId::new(),
        kind: "note".to_owned(),
        title: "Storage Design".to_owned(),
        file_id: None,
        created_at: now,
        updated_at: now,
    };
    storage.upsert_node(&node_a).await.expect("upsert node_a");
    storage.upsert_node(&node_b).await.expect("upsert node_b");
    assert_eq!(
        storage
            .list_nodes(Some("file"))
            .await
            .expect("list file nodes")
            .len(),
        1
    );

    // Self-loop edge must be rejected
    let self_loop = EdgeRecord {
        id: EdgeId::new(),
        source_node_id: node_a.id,
        target_node_id: node_a.id,
        kind: "related".to_owned(),
        is_manual: true,
        provenance: None,
        created_at: now,
    };
    assert!(storage.upsert_edge(&self_loop).await.is_err());

    // Auto edge without provenance must be rejected
    let bad_auto_edge = EdgeRecord {
        id: EdgeId::new(),
        source_node_id: node_a.id,
        target_node_id: node_b.id,
        kind: "related".to_owned(),
        is_manual: false,
        provenance: None,
        created_at: now,
    };
    assert!(storage.upsert_edge(&bad_auto_edge).await.is_err());

    // Valid auto edge + valid manual edge
    let auto_edge = EdgeRecord {
        id: EdgeId::new(),
        source_node_id: node_a.id,
        target_node_id: node_b.id,
        kind: "references".to_owned(),
        is_manual: false,
        provenance: Some("rule:markdown_wikilink".to_owned()),
        created_at: now,
    };
    let manual_edge = EdgeRecord {
        id: EdgeId::new(),
        source_node_id: node_b.id,
        target_node_id: node_a.id,
        kind: "user_defined".to_owned(),
        is_manual: true,
        provenance: None,
        created_at: now,
    };
    storage
        .upsert_edge(&auto_edge)
        .await
        .expect("upsert auto edge");
    storage
        .upsert_edge(&manual_edge)
        .await
        .expect("upsert manual edge");
    assert_eq!(
        storage
            .edges_for_node(node_a.id)
            .await
            .expect("edges")
            .len(),
        2
    );

    // Clearing auto edges by provenance must preserve manual edges
    let cleared = storage
        .clear_auto_edges_by_provenance("rule:markdown_wikilink")
        .await
        .expect("clear auto edges");
    assert_eq!(cleared, 1);
    assert_eq!(
        storage.get_edge(auto_edge.id).await.expect("get auto"),
        None
    );
    assert_eq!(
        storage.get_edge(manual_edge.id).await.expect("get manual"),
        Some(manual_edge.clone())
    );

    // Tags + NodeTags
    let tag = TagRecord {
        id: TagId::new(),
        name: "rust".to_owned(),
        color: Some("#dea584".to_owned()),
        created_at: now,
    };
    storage.upsert_tag(&tag).await.expect("upsert tag");
    storage
        .attach_tag(node_a.id, tag.id)
        .await
        .expect("attach tag");
    storage
        .attach_tag(node_a.id, tag.id)
        .await
        .expect("idempotent attach");
    assert_eq!(
        storage
            .tags_for_node(node_a.id)
            .await
            .expect("tags for node"),
        vec![tag.clone()]
    );
    assert_eq!(
        storage.nodes_for_tag(tag.id).await.expect("nodes for tag"),
        vec![node_a.id]
    );
    assert!(storage
        .detach_tag(node_a.id, tag.id)
        .await
        .expect("detach tag"));

    // Collections + collection_items
    let collection = CollectionRecord {
        id: CollectionId::new(),
        name: "Core Specs".to_owned(),
        description: Some("Architecture documents".to_owned()),
        created_at: now,
    };
    storage
        .upsert_collection(&collection)
        .await
        .expect("upsert collection");
    storage
        .add_collection_item(collection.id, node_a.id)
        .await
        .expect("add item");
    assert_eq!(
        storage
            .list_collection_nodes(collection.id)
            .await
            .expect("list collection nodes"),
        vec![node_a.id]
    );
    assert!(storage
        .remove_collection_item(collection.id, node_a.id)
        .await
        .expect("remove item"));

    // IndexJob
    let job = IndexJobRecord {
        id: IndexJobId::new(),
        root_path: PathBuf::from("/workspace"),
        status: "running".to_owned(),
        processed_items: 42,
        failed_items: 1,
        started_at: now,
        finished_at: None,
    };
    storage.upsert_index_job(&job).await.expect("upsert job");
    assert_eq!(
        storage.get_index_job(job.id).await.expect("get job"),
        Some(job.clone())
    );
    assert_eq!(
        storage
            .list_index_jobs(Some("running"))
            .await
            .expect("list running jobs")
            .len(),
        1
    );

    // UserSettings
    let setting = UserSettingRecord {
        key: "ui.theme".to_owned(),
        value_json: "\"dark\"".to_owned(),
        updated_at: now,
    };
    storage.set_setting(&setting).await.expect("set setting");
    assert_eq!(
        storage.get_setting("ui.theme").await.expect("get setting"),
        Some(setting)
    );
    assert!(storage
        .delete_setting("ui.theme")
        .await
        .expect("del setting"));

    // Deleting file cascades to extracted_contents and sets node.file_id = NULL
    assert!(storage.delete_file(file.id).await.expect("delete file"));
    assert_eq!(
        storage
            .get_extracted_text(file.id)
            .await
            .expect("cascaded content"),
        None
    );
    let node_after = storage
        .get_node(node_a.id)
        .await
        .expect("get node")
        .expect("node remains");
    assert_eq!(node_after.file_id, None);
}

#[tokio::test]
async fn soundboard_and_vocabulary_stores_crud_fk_cascade_and_srs_queries() {
    let storage = SqliteStorage::open_in_memory().expect("in-memory sqlite");
    storage.initialize().await.expect("init");

    // --- SoundStore ---
    let sound_a = sample_sound("Airhorn", "/audio/airhorn.mp3", Some("fx"), Some("Ctrl+1"));
    let sound_b = sample_sound("Chime", "/audio/chime.mp3", Some("alerts"), Some("Ctrl+2"));
    let count = storage
        .upsert_sounds_batch(&[sound_a.clone(), sound_b.clone()])
        .await
        .expect("batch upsert sounds");
    assert_eq!(count, 2);

    assert_eq!(
        storage
            .find_sound_by_shortcut("Ctrl+1")
            .await
            .expect("find shortcut"),
        Some(sound_a.clone())
    );

    // Duplicate shortcut on a different SoundId must fail UNIQUE constraint
    let duplicate_shortcut = sample_sound("Dup", "/audio/dup.mp3", None, Some("Ctrl+1"));
    assert!(matches!(
        storage.upsert_sound(&duplicate_shortcut).await,
        Err(AtlasError::Storage(_))
    ));

    storage
        .set_sound_favorite(sound_b.id, true)
        .await
        .expect("favorite sound_b");
    let favs = storage
        .list_sounds(None, true)
        .await
        .expect("list favorites");
    assert_eq!(favs.len(), 1);
    assert_eq!(favs[0].id, sound_b.id);
    assert!(favs[0].is_favorite);

    let fx_sounds = storage
        .list_sounds(Some("fx"), false)
        .await
        .expect("list fx category");
    assert_eq!(fx_sounds.len(), 1);
    assert_eq!(fx_sounds[0].id, sound_a.id);

    assert!(storage
        .delete_sound(sound_a.id)
        .await
        .expect("delete sound"));
    assert_eq!(storage.get_sound(sound_a.id).await.expect("gone"), None);

    // --- VocabularyStore ---
    let now = Utc::now();
    let mut deck = VocabularyDeckRecord {
        id: VocabularyDeckId::new(),
        name: "TOEIC Essential".to_owned(),
        description: Some("Business vocabulary".to_owned()),
        created_at: now,
    };
    storage.upsert_deck(&deck).await.expect("upsert deck");

    // Inserting vocabulary for a non-existent deck must fail FK constraint
    let orphan_word = VocabularyRecord {
        id: VocabularyId::new(),
        deck_id: VocabularyDeckId::new(),
        word: "orphan".to_owned(),
        meaning: "고아".to_owned(),
        pronunciation: None,
        example: None,
        part_of_speech: None,
        memo: None,
        difficulty: Some(2),
        created_at: now,
    };
    assert!(matches!(
        storage.upsert_vocabulary(&orphan_word).await,
        Err(AtlasError::Storage(_))
    ));

    let word1 = VocabularyRecord {
        id: VocabularyId::new(),
        deck_id: deck.id,
        word: "resilient".to_owned(),
        meaning: "회복력 있는".to_owned(),
        pronunciation: Some("/rɪˈzɪljənt/".to_owned()),
        example: Some("A resilient local-first system.".to_owned()),
        part_of_speech: Some("adjective".to_owned()),
        memo: None,
        difficulty: Some(3),
        created_at: now,
    };
    let word2 = VocabularyRecord {
        id: VocabularyId::new(),
        deck_id: deck.id,
        word: "immutable".to_owned(),
        meaning: "불변의".to_owned(),
        pronunciation: None,
        example: None,
        part_of_speech: Some("adjective".to_owned()),
        memo: None,
        difficulty: Some(4),
        created_at: now + ChronoDuration::seconds(1),
    };
    storage
        .upsert_vocabulary_batch(&[word1.clone(), word2.clone()])
        .await
        .expect("batch upsert vocabulary");

    // Updating the deck via upsert_deck (ON CONFLICT DO UPDATE) MUST NOT cascade-delete words
    deck.description = Some("Updated business deck".to_owned());
    storage.upsert_deck(&deck).await.expect("update deck");
    assert_eq!(
        storage
            .list_vocabulary_by_deck(deck.id)
            .await
            .expect("words preserved")
            .len(),
        2
    );

    // Atomic review + schedule update
    let wrong_rec = LearningRecord {
        id: LearningRecordId::new(),
        vocabulary_id: word1.id,
        mode: "subjective".to_owned(),
        is_correct: false,
        reviewed_at: now,
    };
    let due_schedule = LearningScheduleRecord {
        vocabulary_id: word1.id,
        status: "due_for_review".to_owned(),
        interval_days: 1,
        streak: 0,
        wrong_count: 1,
        next_review_at: now - ChronoDuration::hours(1),
        updated_at: now,
    };
    storage
        .record_review_with_schedule(&wrong_rec, &due_schedule)
        .await
        .expect("record review with schedule");

    // Mismatched vocabulary_id between record and schedule must be rejected before commit
    let mismatched_schedule = LearningScheduleRecord {
        vocabulary_id: word2.id,
        status: "learning".to_owned(),
        interval_days: 3,
        streak: 1,
        wrong_count: 0,
        next_review_at: now + ChronoDuration::days(3),
        updated_at: now,
    };
    assert!(matches!(
        storage
            .record_review_with_schedule(&wrong_rec, &mismatched_schedule)
            .await,
        Err(AtlasError::Validation(_))
    ));

    // Schedule word2 in the future
    storage
        .upsert_learning_schedule(&mismatched_schedule)
        .await
        .expect("upsert future schedule");

    let due = storage
        .list_due_schedules(now, Some(10))
        .await
        .expect("list due");
    assert_eq!(due, vec![due_schedule.clone()]);

    let wrong_ids = storage
        .list_wrong_vocabulary_ids(Some(deck.id))
        .await
        .expect("wrong ids");
    assert_eq!(wrong_ids, vec![word1.id]);

    let history = storage
        .list_learning_records(word1.id)
        .await
        .expect("history");
    assert_eq!(history, vec![wrong_rec]);

    // Deleting deck cascades cleanly to vocabulary, learning_records, and learning_schedules
    assert!(storage.delete_deck(deck.id).await.expect("delete deck"));
    assert_eq!(storage.get_vocabulary(word1.id).await.expect("gone"), None);
    assert_eq!(
        storage
            .get_learning_schedule(word1.id)
            .await
            .expect("schedule cascaded"),
        None
    );
    assert!(storage
        .list_learning_records(word1.id)
        .await
        .expect("records cascaded")
        .is_empty());
}

#[tokio::test]
async fn transaction_and_batch_operations_roll_back_atomically_on_error() {
    let storage = SqliteStorage::open_in_memory().expect("in-memory sqlite");
    storage.initialize().await.expect("init");

    // 1. Explicit with_transaction_async rollback
    let now = Utc::now().to_rfc3339();
    let tx_res: Result<(), AtlasError> = storage
        .with_transaction_async(move |tx| {
            tx.execute(
                "INSERT INTO user_settings (key, value_json, updated_at) VALUES (?1, ?2, ?3)",
                params!["rollback.test", "true", now],
            )
            .map_err(|e| AtlasError::Storage(e.to_string()))?;
            Err(AtlasError::Validation("simulated failure".to_owned()))
        })
        .await;
    assert!(tx_res.is_err());
    assert_eq!(
        storage
            .get_setting("rollback.test")
            .await
            .expect("query setting"),
        None
    );

    // 2. Batch vocabulary insert rollback when second item violates FK
    let deck = VocabularyDeckRecord {
        id: VocabularyDeckId::new(),
        name: "Atomic Deck".to_owned(),
        description: None,
        created_at: Utc::now(),
    };
    storage.upsert_deck(&deck).await.expect("upsert deck");

    let valid_item = VocabularyRecord {
        id: VocabularyId::new(),
        deck_id: deck.id,
        word: "atomic".to_owned(),
        meaning: "원자적인".to_owned(),
        pronunciation: None,
        example: None,
        part_of_speech: None,
        memo: None,
        difficulty: Some(2),
        created_at: Utc::now(),
    };
    let invalid_item = VocabularyRecord {
        id: VocabularyId::new(),
        deck_id: VocabularyDeckId::new(), // non-existent deck -> FK failure
        word: "broken".to_owned(),
        meaning: "실패".to_owned(),
        pronunciation: None,
        example: None,
        part_of_speech: None,
        memo: None,
        difficulty: Some(2),
        created_at: Utc::now(),
    };

    assert!(storage
        .upsert_vocabulary_batch(&[valid_item.clone(), invalid_item])
        .await
        .is_err());
    // First item must have been rolled back as well
    assert_eq!(
        storage
            .get_vocabulary(valid_item.id)
            .await
            .expect("verify rollback"),
        None
    );
}

#[tokio::test]
async fn backup_mutate_and_real_restore_roundtrip_restores_exact_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("atlas.db");
    let backup_path = dir.path().join("backups").join("snapshot-v1.db");
    let corrupt_path = dir.path().join("backups").join("corrupt.db");

    let storage = SqliteStorage::open(&db_path).expect("open file db");
    storage.initialize().await.expect("init");

    // Seed pre-backup state
    let file = sample_file("/docs/original.md", "original.md");
    storage.upsert_file(&file).await.expect("upsert file");
    let sound = sample_sound("Bell", "/audio/bell.mp3", Some("ui"), Some("Alt+B"));
    storage.upsert_sound(&sound).await.expect("upsert sound");
    let setting_v1 = UserSettingRecord {
        key: "sync.mode".to_owned(),
        value_json: "\"local_only\"".to_owned(),
        updated_at: Utc::now(),
    };
    storage
        .set_setting(&setting_v1)
        .await
        .expect("set setting v1");

    // Take backup
    let backup_meta = storage.backup(&backup_path).await.expect("backup");
    assert_eq!(backup_meta.schema_version, LATEST_SCHEMA_VERSION);
    assert!(backup_meta.size_bytes > 0);

    // Mutate live database after backup
    storage
        .delete_sound(sound.id)
        .await
        .expect("delete sound post-backup");
    let post_file = sample_file("/docs/post-backup.md", "post-backup.md");
    storage
        .upsert_file(&post_file)
        .await
        .expect("insert post-backup file");
    storage
        .set_setting(&UserSettingRecord {
            key: "sync.mode".to_owned(),
            value_json: "\"mutated\"".to_owned(),
            updated_at: Utc::now(),
        })
        .await
        .expect("mutate setting");

    // Restoring a corrupted file must fail cleanly without destroying live DB
    tokio::fs::write(&corrupt_path, b"not a valid sqlite database")
        .await
        .expect("write corrupt file");
    assert!(storage.restore(&corrupt_path).await.is_err());
    assert_eq!(
        storage
            .get_file(post_file.id)
            .await
            .expect("live db intact after failed restore"),
        Some(post_file.clone())
    );

    // Real restore from valid backup swaps active connection and restores pre-backup state
    storage.restore(&backup_path).await.expect("real restore");

    assert_eq!(
        storage.get_sound(sound.id).await.expect("sound restored"),
        Some(sound)
    );
    assert_eq!(
        storage.get_file(file.id).await.expect("original file"),
        Some(file)
    );
    assert_eq!(
        storage
            .get_file(post_file.id)
            .await
            .expect("post-backup file removed"),
        None
    );
    assert_eq!(
        storage
            .get_setting("sync.mode")
            .await
            .expect("setting restored")
            .expect("setting exists")
            .value_json,
        "\"local_only\""
    );

    let health = storage.health_check().await.expect("post-restore health");
    assert!(health.integrity_ok);
    assert!(health.foreign_keys_enabled);
    assert_eq!(health.schema_version, LATEST_SCHEMA_VERSION);
    assert_eq!(health.journal_mode.to_lowercase(), "wal");
}

#[tokio::test]
async fn concurrent_tokio_reads_and_writes_are_safe() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("concurrent.db");

    let storage = SqliteStorage::open(&db_path).expect("open db");
    storage.initialize().await.expect("init");

    let deck = VocabularyDeckRecord {
        id: VocabularyDeckId::new(),
        name: "Concurrent Deck".to_owned(),
        description: None,
        created_at: Utc::now(),
    };
    storage.upsert_deck(&deck).await.expect("upsert deck");

    let mut handles = Vec::new();
    for i in 0..16_u32 {
        let store = storage.clone();
        let deck_id = deck.id;
        handles.push(tokio::spawn(async move {
            let file = sample_file(&format!("/concurrent/file_{i}.md"), &format!("file_{i}.md"));
            store.upsert_file(&file).await?;
            let loaded = store.get_file(file.id).await?;
            assert_eq!(loaded, Some(file));

            let sound = sample_sound(
                &format!("Sound {i}"),
                &format!("/audio/s_{i}.mp3"),
                Some("batch"),
                None,
            );
            store.upsert_sound(&sound).await?;

            let word = VocabularyRecord {
                id: VocabularyId::new(),
                deck_id,
                word: format!("word_{i}"),
                meaning: format!("뜻_{i}"),
                pronunciation: None,
                example: None,
                part_of_speech: None,
                memo: None,
                difficulty: Some(((i % 5) + 1) as u8),
                created_at: Utc::now(),
            };
            store.upsert_vocabulary(&word).await?;
            Ok::<(), AtlasError>(())
        }));
    }

    for handle in handles {
        handle
            .await
            .expect("task join")
            .expect("concurrent storage op");
    }

    assert_eq!(storage.list_files(true).await.expect("files").len(), 16);
    assert_eq!(
        storage
            .list_sounds(Some("batch"), false)
            .await
            .expect("sounds")
            .len(),
        16
    );
    assert_eq!(
        storage
            .list_vocabulary_by_deck(deck.id)
            .await
            .expect("words")
            .len(),
        16
    );
    assert!(storage.integrity_check().await.expect("integrity"));
}
