//! Phase 5 integration tests for `atlas-graph` (spec.md Sections 10, 18.3, 19.2).
//!
//! Covers:
//! - Node & Edge CRUD, filtering, pagination, and self-loop / provenance validation
//! - All 7 `AutoLinkRule` rules (`FolderHierarchy`, `CommonTag`, `DocumentReference`,
//!   `IdenticalFileHash`, `ExplicitLink`, `UserRule`, `TextSimilarity`) with provenance
//! - Manual-edge preservation across `recompute_auto_links`, `clear_auto_edges`, and
//!   `GraphIndexSink` file updates/removals
//! - `GraphLayoutStore` persistence across SQLite reopen + invalid zoom/NaN rejection
//! - 500-node 2D layout calculation & progressive viewport culling

use std::collections::HashSet;
use std::path::PathBuf;

use chrono::Utc;

use atlas_core::{AtlasError, EdgeId, FileId, NodeId, TagId};
use atlas_graph::{
    compute_layout_2d, select_visible_subgraph, AutoLinkConfig, AutoLinkEngine, AutoLinkRule,
    EdgeKind, EdgeManager, EdgeOrigin, ForceLayoutConfig, GraphEdge, GraphLayoutSnapshot,
    GraphLayoutStore, GraphNode, LocalAutoLinkEngine, NodeFilter, NodeKind, NodeManager,
    NodePosition2D, SqliteGraphService, UserLinkRule, ViewportRect,
};
use atlas_indexer::GraphIndexSink;
use atlas_storage::{
    ContentStore, FileRecord, GraphStore, MetadataStore, SqliteStorage, StorageBackend, TagRecord,
};

fn make_file(path: &str, name: &str, hash: &str) -> FileRecord {
    let now = Utc::now();
    FileRecord {
        id: FileId::new(),
        path: PathBuf::from(path),
        name: name.to_owned(),
        extension: Some("md".to_owned()),
        size_bytes: 256,
        content_hash: Some(hash.to_owned()),
        modified_at: Some(now),
        indexed_at: Some(now),
        is_missing: false,
    }
}

#[tokio::test]
async fn node_and_edge_crud_filtering_pagination_and_validation() {
    let storage = SqliteStorage::open_in_memory().expect("sqlite");
    storage.initialize().await.expect("init");
    let graph = SqliteGraphService::new(storage.clone());

    let now = Utc::now();
    let n1 = GraphNode {
        id: NodeId::new(),
        kind: NodeKind::Note,
        title: "Rust Architecture".to_owned(),
        file_id: None,
        created_at: now,
    };
    let n2 = GraphNode {
        id: NodeId::new(),
        kind: NodeKind::Document,
        title: "SQLite Storage Spec".to_owned(),
        file_id: None,
        created_at: now,
    };
    graph.upsert_node(&n1).await.expect("upsert n1");
    graph.upsert_node(&n2).await.expect("upsert n2");
    assert_eq!(
        graph.get_node(n1.id).await.expect("get n1"),
        Some(n1.clone())
    );
    assert_eq!(graph.list_all_nodes().await.expect("list all").len(), 2);

    // Tag & filtered query
    let tag = TagRecord {
        id: TagId::new(),
        name: "core".to_owned(),
        color: None,
        created_at: now,
    };
    storage.upsert_tag(&tag).await.expect("upsert tag");
    storage.attach_tag(n1.id, tag.id).await.expect("attach tag");

    let filtered = graph
        .list_nodes_filtered(
            &NodeFilter {
                kinds: vec![NodeKind::Note],
                title_contains: Some("rust".to_owned()),
                tag_ids: vec![tag.id],
            },
            10,
            0,
        )
        .await
        .expect("filtered nodes");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].id, n1.id);

    // Self-loop and empty auto provenance rejected
    let self_loop = GraphEdge {
        id: EdgeId::new(),
        source: n1.id,
        target: n1.id,
        kind: EdgeKind::Related,
        origin: EdgeOrigin::Manual,
        created_at: now,
    };
    assert!(matches!(
        graph.create_edge(&self_loop).await,
        Err(AtlasError::Validation(_))
    ));

    let empty_prov = GraphEdge {
        id: EdgeId::new(),
        source: n1.id,
        target: n2.id,
        kind: EdgeKind::Related,
        origin: EdgeOrigin::Auto {
            rule: AutoLinkRule::CommonTag,
            source: "   ".to_owned(),
        },
        created_at: now,
    };
    assert!(matches!(
        graph.create_edge(&empty_prov).await,
        Err(AtlasError::Validation(_))
    ));

    // Valid manual edge + pagination + deletion
    let manual = graph
        .create_manual_edge(n1.id, n2.id, EdgeKind::UserDefined)
        .await
        .expect("create manual edge");
    assert_eq!(graph.edges_for_node(n1.id).await.expect("edges").len(), 1);
    assert_eq!(graph.list_edges_page(10, 0).await.expect("page").len(), 1);
    assert!(graph.remove_edge(manual.id).await.expect("remove edge"));
    assert!(graph.edges_for_node(n1.id).await.expect("empty").is_empty());

    graph.remove_node(n2.id).await.expect("remove n2");
    assert_eq!(graph.get_node(n2.id).await.expect("gone"), None);
}

#[tokio::test]
async fn auto_linking_rules_record_provenance_and_preserve_manual_links() {
    let storage = SqliteStorage::open_in_memory().expect("sqlite");
    storage.initialize().await.expect("init");
    let graph = SqliteGraphService::new(storage.clone());
    let now = Utc::now();

    // Seed files in same folder + identical hash + markdown reference + wikilink + similar text
    let file_a = make_file("/vault/docs/alpha.md", "alpha.md", "hash_shared_123");
    let file_b = make_file("/vault/docs/beta.md", "beta.md", "hash_shared_123");
    let file_c = make_file("/vault/notes/gamma.md", "gamma.md", "hash_unique_999");

    storage.upsert_file(&file_a).await.expect("upsert file_a");
    storage.upsert_file(&file_b).await.expect("upsert file_b");
    storage.upsert_file(&file_c).await.expect("upsert file_c");

    storage
        .put_extracted_text(
            file_a.id,
            "Atlas local knowledge graph architecture engine storage index see [Beta](beta.md) and [[Target Note]]",
        )
        .await
        .expect("text a");
    storage
        .put_extracted_text(
            file_b.id,
            "Atlas local knowledge graph architecture engine storage index overview",
        )
        .await
        .expect("text b");
    storage
        .put_extracted_text(file_c.id, "Unrelated cooking recipe ingredients")
        .await
        .expect("text c");

    // Create file & folder nodes via GraphIndexSink
    graph.on_file_indexed(&file_a).await.expect("sink a");
    graph.on_file_indexed(&file_b).await.expect("sink b");
    graph.on_file_indexed(&file_c).await.expect("sink c");

    let node_a = graph
        .find_node_by_file_id(file_a.id)
        .await
        .expect("find a")
        .expect("node a");
    let node_b = graph
        .find_node_by_file_id(file_b.id)
        .await
        .expect("find b")
        .expect("node b");

    // Add explicit wikilink target note & shared tag
    let target_note = GraphNode {
        id: NodeId::new(),
        kind: NodeKind::Note,
        title: "Target Note".to_owned(),
        file_id: None,
        created_at: now,
    };
    graph
        .upsert_node(&target_note)
        .await
        .expect("upsert target note");

    let shared_tag = TagRecord {
        id: TagId::new(),
        name: "architecture".to_owned(),
        color: None,
        created_at: now,
    };
    storage.upsert_tag(&shared_tag).await.expect("upsert tag");
    storage
        .attach_tag(node_a.id, shared_tag.id)
        .await
        .expect("tag a");
    storage
        .attach_tag(target_note.id, shared_tag.id)
        .await
        .expect("tag target");

    // Protected user-created manual link
    let manual_edge = graph
        .create_manual_edge(node_a.id, target_note.id, EdgeKind::UserDefined)
        .await
        .expect("create manual edge");

    let config = AutoLinkConfig {
        enable_folder_hierarchy: true,
        enable_common_tag: true,
        enable_document_reference: true,
        enable_identical_file_hash: true,
        enable_explicit_link: true,
        enable_text_similarity: true,
        text_similarity_threshold: 0.35,
        user_rules: vec![UserLinkRule {
            name: "alpha_to_target".to_owned(),
            source_title_contains: "alpha".to_owned(),
            target_title_contains: "Target".to_owned(),
            edge_kind: EdgeKind::Related,
        }],
    };
    let engine = LocalAutoLinkEngine::new(graph.clone(), config).expect("auto link engine");

    let created_first = engine
        .recompute_auto_links()
        .await
        .expect("recompute auto links");
    assert!(created_first > 0);

    // Second recompute must be idempotent/deduplicated and still keep manual edge
    let _created_second = engine
        .recompute_auto_links()
        .await
        .expect("second recompute");

    let all_edges = graph.list_all_edges().await.expect("list all edges");
    assert!(
        all_edges.iter().any(|e| e.id == manual_edge.id),
        "manual edge must survive recompute_auto_links"
    );

    let rules_found: HashSet<AutoLinkRule> = all_edges
        .iter()
        .filter_map(|e| match &e.origin {
            EdgeOrigin::Auto { rule, source } => {
                assert!(
                    !source.trim().is_empty(),
                    "auto provenance must be non-empty"
                );
                Some(*rule)
            }
            EdgeOrigin::Manual => None,
        })
        .collect();

    for expected_rule in [
        AutoLinkRule::FolderHierarchy,
        AutoLinkRule::CommonTag,
        AutoLinkRule::DocumentReference,
        AutoLinkRule::IdenticalFileHash,
        AutoLinkRule::ExplicitLink,
        AutoLinkRule::UserRule,
        AutoLinkRule::TextSimilarity,
    ] {
        assert!(
            rules_found.contains(&expected_rule),
            "expected auto-link rule {expected_rule:?} to produce at least one edge; found: {rules_found:?}"
        );
    }

    // Clearing auto edges by rule must preserve manual edge
    let cleared_tag_edges = graph
        .clear_auto_edges(AutoLinkRule::CommonTag)
        .await
        .expect("clear common tag edges");
    assert!(cleared_tag_edges >= 1);
    assert!(graph
        .edges_for_node(node_a.id)
        .await
        .expect("edges for node_a")
        .iter()
        .any(|e| e.id == manual_edge.id));

    // Re-indexing file_a or removing unrelated file_b must preserve manual edge on node_a
    graph.on_file_indexed(&file_a).await.expect("reindex a");
    graph.on_file_removed(file_b.id).await.expect("remove b");
    assert!(graph
        .edges_for_node(node_a.id)
        .await
        .expect("edges after sink ops")
        .iter()
        .any(|e| e.id == manual_edge.id));
    assert!(node_b.id != node_a.id);
}

#[tokio::test]
async fn layout_persists_across_reopen_validates_inputs_and_culls_500_node_graph() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("graph_layout.db");

    let node_id = NodeId::new();
    let valid_snapshot = GraphLayoutSnapshot {
        pan_x: -42.5,
        pan_y: 18.25,
        zoom: 1.5,
        positions: vec![NodePosition2D {
            node_id,
            x: 120.0,
            y: -85.0,
        }],
    };

    // 1. Validate rejection of bad zoom / NaN coordinates, then persist valid layout
    {
        let storage = SqliteStorage::open(&db_path).expect("open db");
        storage.initialize().await.expect("init");
        let graph = SqliteGraphService::new(storage);

        let bad_zoom = GraphLayoutSnapshot {
            zoom: 0.0,
            ..valid_snapshot.clone()
        };
        assert!(matches!(
            graph.save_layout(&bad_zoom).await,
            Err(AtlasError::Validation(_))
        ));

        let nan_pos = GraphLayoutSnapshot {
            positions: vec![NodePosition2D {
                node_id,
                x: f64::NAN,
                y: 0.0,
            }],
            ..valid_snapshot.clone()
        };
        assert!(matches!(
            graph.save_layout(&nan_pos).await,
            Err(AtlasError::Validation(_))
        ));

        graph
            .save_layout(&valid_snapshot)
            .await
            .expect("save valid layout");
    }

    // 2. Reopen SQLite from disk and verify layout restoration
    {
        let reopened = SqliteStorage::open(&db_path).expect("reopen db");
        reopened.initialize().await.expect("init reopened");
        let graph = SqliteGraphService::new(reopened);
        let loaded = graph
            .load_layout()
            .await
            .expect("load layout")
            .expect("layout persisted");
        assert_eq!(loaded, valid_snapshot);
    }

    // 3. 500-node 2D layout + progressive viewport culling
    let now = Utc::now();
    let nodes: Vec<GraphNode> = (0..500)
        .map(|i| GraphNode {
            id: NodeId::new(),
            kind: NodeKind::File,
            title: format!("File {i}"),
            file_id: None,
            created_at: now,
        })
        .collect();
    let edges: Vec<GraphEdge> = (0..499)
        .map(|i| GraphEdge {
            id: EdgeId::new(),
            source: nodes[i].id,
            target: nodes[i + 1].id,
            kind: EdgeKind::Related,
            origin: EdgeOrigin::Manual,
            created_at: now,
        })
        .collect();

    let positions = compute_layout_2d(
        &nodes,
        &edges,
        None,
        &ForceLayoutConfig {
            iterations: 25,
            ..ForceLayoutConfig::default()
        },
    )
    .expect("500-node layout");
    assert_eq!(positions.len(), 500);
    assert!(positions.iter().all(|p| p.x.is_finite() && p.y.is_finite()));

    let viewport = ViewportRect {
        min_x: -100_000.0,
        min_y: -100_000.0,
        max_x: 100_000.0,
        max_y: 100_000.0,
        zoom: 1.0,
    };
    let culled = select_visible_subgraph(&positions, &edges, &viewport, 75).expect("cull");
    assert_eq!(culled.total_nodes, 500);
    assert_eq!(culled.nodes.len(), 75);
    assert!(culled.truncated);
    let visible_ids: HashSet<NodeId> = culled.nodes.iter().map(|n| n.node_id).collect();
    assert!(culled
        .edges
        .iter()
        .all(|e| visible_ids.contains(&e.source) && visible_ids.contains(&e.target)));
}
