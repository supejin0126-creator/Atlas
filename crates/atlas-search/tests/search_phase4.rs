//! Phase 4 integration tests for `atlas-search` (spec.md Sections 9 & 18.2).
//!
//! Covers:
//! - Unified search across files, paths, extensions, extracted text, notes, graph nodes,
//!   tags, collections, and English+Korean vocabulary
//! - Compound `SearchFilter` combinations (including filter-only empty-text queries,
//!   tag/collection filters, size/date bounds)
//! - All 6 `SearchSort` orders and `limit`/`offset`/`total_hits` pagination
//! - End-to-end `LocalIndexingController` -> `TantivySearchEngine` (`SearchIndexSink`) live sync
//! - `rebuild_index` reconstructing a fresh index from `SqliteStorage`
//! - Malformed query resilience and concurrent Tokio searches

use std::path::PathBuf;
use std::sync::Arc;

use chrono::{Duration as ChronoDuration, Utc};

use atlas_core::{
    CollectionId, EventBus, FileChangeKind, NodeId, TagId, VocabularyDeckId, VocabularyId,
};
use atlas_indexer::{
    ContentExtractorRegistry, IndexingController, IndexingPolicy, IndexingScope,
    LocalFileDiscoverer, LocalIndexingController, LocalMetadataExtractor, WatchEvent,
};
use atlas_search::{
    SearchDocument, SearchEngine, SearchFilter, SearchQuery, SearchSort, SearchTarget,
    TantivySearchEngine,
};
use atlas_storage::{
    CollectionRecord, GraphStore, MetadataStore, NodeRecord, SqliteStorage, StorageBackend,
    TagRecord, VocabularyDeckRecord, VocabularyRecord, VocabularyStore,
};

fn doc(
    doc_id: &str,
    target: SearchTarget,
    title: &str,
    body: Option<&str>,
    path: Option<&str>,
    extension: Option<&str>,
    size_bytes: Option<u64>,
    modified_at: Option<chrono::DateTime<Utc>>,
) -> SearchDocument {
    SearchDocument {
        doc_id: doc_id.to_owned(),
        target,
        title: title.to_owned(),
        body: body.map(str::to_owned),
        path: path.map(PathBuf::from),
        extension: extension.map(str::to_owned),
        size_bytes,
        modified_at,
        tag_ids: Vec::new(),
        collection_ids: Vec::new(),
    }
}

fn default_query(text: &str) -> SearchQuery {
    SearchQuery {
        text: text.to_owned(),
        filter: SearchFilter::default(),
        sort: SearchSort::Relevance,
        limit: 50,
        offset: 0,
    }
}

#[tokio::test]
async fn searches_all_domain_targets_including_korean_and_english_vocabulary() {
    let engine = TantivySearchEngine::in_memory(None).expect("in-memory tantivy");
    let now = Utc::now();

    let docs = vec![
        doc(
            "file:1",
            SearchTarget::DocumentText,
            "architecture.md",
            Some("Atlas uses a local first Rust modular architecture without cloud dependency."),
            Some("/workspace/docs/architecture.md"),
            Some("md"),
            Some(1024),
            Some(now),
        ),
        doc(
            "note:1",
            SearchTarget::Note,
            "Daily PKM Note",
            Some("개인 지식 그래프와 로컬 검색 설계 메모"),
            None,
            None,
            None,
            Some(now),
        ),
        doc(
            "node:1",
            SearchTarget::GraphNode,
            "Knowledge Graph Core",
            Some("2D graph node connecting architecture docs"),
            None,
            None,
            None,
            Some(now),
        ),
        doc(
            "tag:1",
            SearchTarget::Tag,
            "rust-systems",
            None,
            None,
            None,
            None,
            Some(now),
        ),
        doc(
            "collection:1",
            SearchTarget::Collection,
            "Core References",
            Some("Curated architecture documents"),
            None,
            None,
            None,
            Some(now),
        ),
        doc(
            "vocab:1",
            SearchTarget::Vocabulary,
            "resilient",
            Some("회복력 있는 - A resilient local-first system"),
            None,
            None,
            None,
            Some(now),
        ),
    ];

    let indexed = engine
        .index_documents_batch(docs)
        .await
        .expect("batch index");
    assert_eq!(indexed, 6);

    // 1. Phrase + exclusion + inline ext
    let res = engine
        .search(&default_query(r#""local first" -cloud ext:md"#))
        .await
        .expect("phrase query");
    // Excluded "cloud" appears in file:1 body, so file:1 should be excluded
    assert!(!res.hits.iter().any(|h| h.doc_id == "file:1"));

    let res_ok = engine
        .search(&default_query(r#""local first" ext:md"#))
        .await
        .expect("phrase match");
    assert_eq!(res_ok.hits.len(), 1);
    assert_eq!(res_ok.hits[0].doc_id, "file:1");
    assert!(res_ok.hits[0].preview.is_some());

    // 2. Korean vocabulary meaning search + inline target:vocabulary
    let ko_vocab = engine
        .search(&default_query("회복력 target:vocabulary"))
        .await
        .expect("korean vocab search");
    assert_eq!(ko_vocab.hits.len(), 1);
    assert_eq!(ko_vocab.hits[0].doc_id, "vocab:1");
    assert_eq!(ko_vocab.hits[0].target, SearchTarget::Vocabulary);

    // 3. English vocabulary word search
    let en_vocab = engine
        .search(&default_query("resilient"))
        .await
        .expect("english vocab search");
    assert_eq!(en_vocab.hits.len(), 1);
    assert_eq!(en_vocab.hits[0].doc_id, "vocab:1");

    // 4. Korean note search
    let ko_note = engine
        .search(&default_query("지식 그래프"))
        .await
        .expect("korean note search");
    assert!(ko_note.hits.iter().any(|h| h.doc_id == "note:1"));

    // 5. GraphNode, Tag, Collection targets
    let node_res = engine
        .search(&default_query("target:graph_node Knowledge"))
        .await
        .expect("node search");
    assert_eq!(node_res.hits.len(), 1);
    assert_eq!(node_res.hits[0].doc_id, "node:1");

    let tag_res = engine
        .search(&default_query("target:tag rust-systems"))
        .await
        .expect("tag search");
    assert_eq!(tag_res.hits.len(), 1);
    assert_eq!(tag_res.hits[0].doc_id, "tag:1");

    let col_res = engine
        .search(&default_query("target:collection Curated"))
        .await
        .expect("collection search");
    assert_eq!(col_res.hits.len(), 1);
    assert_eq!(col_res.hits[0].doc_id, "collection:1");
}

#[tokio::test]
async fn compound_filters_all_six_sorts_and_pagination() {
    let engine = TantivySearchEngine::in_memory(None).expect("in-memory tantivy");
    let base_time = Utc::now();
    let tag_rust = TagId::new();
    let tag_other = TagId::new();
    let col_main = CollectionId::new();

    let mut d1 = doc(
        "d1",
        SearchTarget::DocumentText,
        "Charlie.rs",
        Some("atlas common token"),
        Some("/src/charlie.rs"),
        Some("rs"),
        Some(300),
        Some(base_time - ChronoDuration::hours(3)),
    );
    d1.tag_ids = vec![tag_rust];
    d1.collection_ids = vec![col_main];

    let mut d2 = doc(
        "d2",
        SearchTarget::DocumentText,
        "Alpha.rs",
        Some("atlas common token atlas"),
        Some("/src/alpha.rs"),
        Some("rs"),
        Some(100),
        Some(base_time - ChronoDuration::hours(1)),
    );
    d2.tag_ids = vec![tag_rust];
    d2.collection_ids = vec![col_main];

    let mut d3 = doc(
        "d3",
        SearchTarget::DocumentText,
        "Bravo.md",
        Some("atlas common token"),
        Some("/docs/bravo.md"),
        Some("md"),
        Some(500),
        Some(base_time - ChronoDuration::hours(2)),
    );
    d3.tag_ids = vec![tag_rust, tag_other];
    d3.collection_ids = vec![col_main];

    let mut d4 = doc(
        "d4",
        SearchTarget::DocumentText,
        "Delta.rs",
        Some("atlas common token"),
        Some("/src/delta.rs"),
        Some("rs"),
        Some(200),
        Some(base_time),
    );
    d4.tag_ids = vec![tag_other];

    engine
        .index_documents_batch(vec![d1, d2, d3, d4])
        .await
        .expect("index batch");

    // 1. Empty-text compound filter (tag + collection + extension + size + modified bounds)
    let filtered = engine
        .search(&SearchQuery {
            text: String::new(),
            filter: SearchFilter {
                targets: vec![SearchTarget::DocumentText],
                extensions: vec!["rs".to_owned()],
                min_size_bytes: Some(100),
                max_size_bytes: Some(300),
                modified_after: Some(base_time - ChronoDuration::hours(4)),
                modified_before: Some(base_time),
                tag_ids: vec![tag_rust],
                collection_ids: vec![col_main],
            },
            sort: SearchSort::SizeAsc,
            limit: 20,
            offset: 0,
        })
        .await
        .expect("compound filter");
    assert_eq!(filtered.total_hits, 2);
    let ids: Vec<&str> = filtered.hits.iter().map(|h| h.doc_id.as_str()).collect();
    assert_eq!(ids, vec!["d2", "d1"]);

    // 2. Verify all 6 SearchSort orders
    let sort_check = |sort: SearchSort| SearchQuery {
        text: "atlas".to_owned(),
        filter: SearchFilter::default(),
        sort,
        limit: 10,
        offset: 0,
    };

    let rel = engine
        .search(&sort_check(SearchSort::Relevance))
        .await
        .expect("rel");
    assert_eq!(rel.total_hits, 4);

    let mod_desc = engine
        .search(&sort_check(SearchSort::ModifiedDesc))
        .await
        .expect("mod_desc");
    assert_eq!(
        mod_desc
            .hits
            .iter()
            .map(|h| h.doc_id.as_str())
            .collect::<Vec<_>>(),
        vec!["d4", "d2", "d3", "d1"]
    );

    let mod_asc = engine
        .search(&sort_check(SearchSort::ModifiedAsc))
        .await
        .expect("mod_asc");
    assert_eq!(
        mod_asc
            .hits
            .iter()
            .map(|h| h.doc_id.as_str())
            .collect::<Vec<_>>(),
        vec!["d1", "d3", "d2", "d4"]
    );

    let size_desc = engine
        .search(&sort_check(SearchSort::SizeDesc))
        .await
        .expect("size_desc");
    assert_eq!(
        size_desc
            .hits
            .iter()
            .map(|h| h.doc_id.as_str())
            .collect::<Vec<_>>(),
        vec!["d3", "d1", "d4", "d2"]
    );

    let size_asc = engine
        .search(&sort_check(SearchSort::SizeAsc))
        .await
        .expect("size_asc");
    assert_eq!(
        size_asc
            .hits
            .iter()
            .map(|h| h.doc_id.as_str())
            .collect::<Vec<_>>(),
        vec!["d2", "d4", "d1", "d3"]
    );

    let title_asc = engine
        .search(&sort_check(SearchSort::TitleAsc))
        .await
        .expect("title_asc");
    assert_eq!(
        title_asc
            .hits
            .iter()
            .map(|h| h.doc_id.as_str())
            .collect::<Vec<_>>(),
        vec!["d2", "d3", "d1", "d4"]
    );

    // 3. Pagination (limit + offset + total_hits)
    let page1 = engine
        .search(&SearchQuery {
            text: "atlas".to_owned(),
            filter: SearchFilter::default(),
            sort: SearchSort::TitleAsc,
            limit: 2,
            offset: 0,
        })
        .await
        .expect("page 1");
    let page2 = engine
        .search(&SearchQuery {
            text: "atlas".to_owned(),
            filter: SearchFilter::default(),
            sort: SearchSort::TitleAsc,
            limit: 2,
            offset: 2,
        })
        .await
        .expect("page 2");

    assert_eq!(page1.total_hits, 4);
    assert_eq!(page2.total_hits, 4);
    assert_eq!(
        page1
            .hits
            .iter()
            .map(|h| h.doc_id.as_str())
            .collect::<Vec<_>>(),
        vec!["d2", "d3"]
    );
    assert_eq!(
        page2
            .hits
            .iter()
            .map(|h| h.doc_id.as_str())
            .collect::<Vec<_>>(),
        vec!["d1", "d4"]
    );
}

#[tokio::test]
async fn end_to_end_indexer_to_search_sink_and_rebuild_from_sqlite() {
    let dir = tempfile::tempdir().expect("tempdir");
    let vault = dir.path().join("vault");
    let index_dir = dir.path().join("tantivy_index");
    tokio::fs::create_dir_all(&vault)
        .await
        .expect("mkdir vault");

    let note_path = vault.join("guide.md");
    tokio::fs::write(
        &note_path,
        "# Atlas Guide\nInitial searchable content zebra",
    )
    .await
    .expect("write guide");

    let storage = SqliteStorage::open_in_memory().expect("sqlite");
    storage.initialize().await.expect("init sqlite");

    // Seed non-file entities in SqliteStorage to verify rebuild_index covers everything
    let now = Utc::now();
    let tag = TagRecord {
        id: TagId::new(),
        name: "local-first".to_owned(),
        color: None,
        created_at: now,
    };
    storage.upsert_tag(&tag).await.expect("upsert tag");

    let collection = CollectionRecord {
        id: CollectionId::new(),
        name: "Atlas Blueprint".to_owned(),
        description: Some("Unified architecture collection".to_owned()),
        created_at: now,
    };
    storage
        .upsert_collection(&collection)
        .await
        .expect("upsert collection");

    let node = NodeRecord {
        id: NodeId::new(),
        kind: "note".to_owned(),
        title: "Graph Synthesis".to_owned(),
        file_id: None,
        created_at: now,
        updated_at: now,
    };
    storage.upsert_node(&node).await.expect("upsert node");
    storage
        .attach_tag(node.id, tag.id)
        .await
        .expect("attach tag");
    storage
        .add_collection_item(collection.id, node.id)
        .await
        .expect("add collection item");

    let deck = VocabularyDeckRecord {
        id: VocabularyDeckId::new(),
        name: "Daily English".to_owned(),
        description: None,
        created_at: now,
    };
    storage.upsert_deck(&deck).await.expect("upsert deck");
    let vocab = VocabularyRecord {
        id: VocabularyId::new(),
        deck_id: deck.id,
        word: "ephemeral".to_owned(),
        meaning: "일시적인".to_owned(),
        pronunciation: None,
        example: None,
        part_of_speech: Some("adjective".to_owned()),
        memo: None,
        difficulty: Some(3),
        created_at: now,
    };
    storage
        .upsert_vocabulary(&vocab)
        .await
        .expect("upsert vocab");

    // Wire LocalIndexingController -> TantivySearchEngine via SearchIndexSink
    let engine = Arc::new(
        TantivySearchEngine::open_or_create(&index_dir, Some(storage.clone()))
            .expect("open disk tantivy"),
    );

    let policy = IndexingPolicy {
        scope: IndexingScope::DesktopFullDisk,
        excluded_paths: vec![],
        follow_symlinks: false,
        skip_network_drives: true,
        max_file_size_bytes: 1024 * 1024,
        max_concurrency: 2,
    };
    let controller = LocalIndexingController::new(
        storage.clone(),
        EventBus::new(32),
        policy,
        Arc::new(LocalFileDiscoverer::new().with_default_os_exclusions(false)),
        Arc::new(LocalMetadataExtractor::new()),
        Arc::new(ContentExtractorRegistry::with_defaults()),
    )
    .expect("controller")
    .with_search_sink(Arc::clone(&engine) as Arc<dyn atlas_indexer::SearchIndexSink>);

    // 1. Live indexing sync
    let job_id = controller
        .start_job(vec![vault.clone()])
        .await
        .expect("start job");
    controller.wait_for_job(job_id).await.expect("wait job");

    let hit1 = engine
        .search(&default_query("zebra"))
        .await
        .expect("search zebra");
    assert_eq!(hit1.total_hits, 1);

    // 2. Live update via watch event
    tokio::fs::write(&note_path, "# Atlas Guide\nUpdated content narwhal")
        .await
        .expect("update guide");
    controller
        .handle_watch_event(&WatchEvent {
            path: note_path.clone(),
            previous_path: None,
            kind: FileChangeKind::Modified,
            observed_at: Utc::now(),
        })
        .await
        .expect("handle modify");

    assert_eq!(
        engine
            .search(&default_query("zebra"))
            .await
            .expect("old gone")
            .total_hits,
        0
    );
    assert_eq!(
        engine
            .search(&default_query("narwhal"))
            .await
            .expect("new found")
            .total_hits,
        1
    );

    // 3. Rebuild a brand-new index from SqliteStorage
    let rebuilt_engine =
        TantivySearchEngine::in_memory(Some(storage.clone())).expect("fresh engine");
    let rebuilt_count = rebuilt_engine.rebuild_index().await.expect("rebuild index");
    assert!(
        rebuilt_count >= 5,
        "expected files+node+tag+collection+vocab rebuilt"
    );

    assert_eq!(
        rebuilt_engine
            .search(&default_query("narwhal"))
            .await
            .expect("rebuilt file")
            .total_hits,
        1
    );
    assert_eq!(
        rebuilt_engine
            .search(&default_query("일시적인"))
            .await
            .expect("rebuilt korean vocab")
            .total_hits,
        1
    );
    assert_eq!(
        rebuilt_engine
            .search(&default_query("Graph Synthesis"))
            .await
            .expect("rebuilt node")
            .total_hits,
        1
    );

    // 4. Live delete via watch event removes from search index
    tokio::fs::remove_file(&note_path)
        .await
        .expect("delete guide");
    controller
        .handle_watch_event(&WatchEvent {
            path: note_path,
            previous_path: None,
            kind: FileChangeKind::Deleted,
            observed_at: Utc::now(),
        })
        .await
        .expect("handle delete");
    assert_eq!(
        engine
            .search(&default_query("narwhal"))
            .await
            .expect("deleted from search")
            .total_hits,
        0
    );
}

#[tokio::test]
async fn malformed_queries_are_resilient_and_concurrent_searches_succeed() {
    let engine = Arc::new(TantivySearchEngine::in_memory(None).expect("in-memory tantivy"));
    engine
        .index_document(&doc(
            "doc:1",
            SearchTarget::DocumentText,
            "Sample Rust File",
            Some("Concurrent search resilience test for Atlas"),
            Some("/sample.rs"),
            Some("rs"),
            Some(128),
            Some(Utc::now()),
        ))
        .await
        .expect("index doc");

    // Malformed queries never error
    for raw in [
        "\"unclosed quote",
        "a:b:c [foo]* (bar)? \\baz\\",
        "   ",
        "--- !!! ???",
        "target:unknown ext:",
    ] {
        let res = engine.search(&default_query(raw)).await;
        assert!(res.is_ok(), "malformed query `{raw}` failed: {res:?}");
    }

    // Concurrent queries
    let mut handles = Vec::new();
    for _ in 0..12 {
        let eng = Arc::clone(&engine);
        handles.push(tokio::spawn(async move {
            let res = eng.search(&default_query("resilience")).await?;
            assert_eq!(res.total_hits, 1);
            assert_eq!(res.hits[0].doc_id, "doc:1");
            Ok::<(), atlas_core::AtlasError>(())
        }));
    }
    for handle in handles {
        handle
            .await
            .expect("join search task")
            .expect("concurrent search ok");
    }
}
