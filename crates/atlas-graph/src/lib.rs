//! Atlas Graph — 2D knowledge graph nodes, edges, automatic linking with provenance,
//! protected manual linking, and layout persistence contracts (spec.md Section 10).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use atlas_core::{
    AtlasError, AtlasResult, EdgeId, FileId, Module, ModuleContext, ModuleDescriptor, ModuleHealth,
    ModuleId, NodeId,
};

pub mod auto_linker;
pub mod layout;
pub mod store;

pub use auto_linker::{
    extract_markdown_link_targets, extract_wiki_links, jaccard_similarity, AutoLinkConfig,
    LocalAutoLinkEngine, UserLinkRule,
};
pub use layout::{
    compute_layout_2d, select_visible_subgraph, ForceLayoutConfig, ViewportRect, VisibleSubgraph,
    MAX_LAYOUT_ITERATIONS,
};
pub use store::{
    auto_link_rule_to_slug, decode_provenance, edge_kind_to_slug, encode_provenance,
    node_kind_to_slug, slug_to_auto_link_rule, slug_to_edge_kind, slug_to_node_kind,
    validate_layout_snapshot, NodeFilter, SqliteGraphService, GRAPH_LAYOUT_SETTING_KEY,
};

/// Knowledge graph node types (spec.md 10.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    /// Local file node.
    File,
    /// Directory/folder node.
    Folder,
    /// Structured document node.
    Document,
    /// Personal PKM note node.
    Note,
    /// Tag node.
    Tag,
    /// Collection node.
    Collection,
}

/// Knowledge graph edge types (spec.md 10.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    /// General semantic or associative relationship.
    Related,
    /// Containment relationship (e.g. collection/folder contains item).
    Contains,
    /// Explicit or parsed document reference.
    References,
    /// Hierarchical parent edge.
    ParentOf,
    /// Hierarchical child edge.
    ChildOf,
    /// Node tagged with a tag node.
    TaggedWith,
    /// Custom user-defined link.
    UserDefined,
}

/// Rule that produced an automatic link (spec.md 10.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoLinkRule {
    /// Derived from directory hierarchy.
    FolderHierarchy,
    /// Shared tag between nodes.
    CommonTag,
    /// In-document link/reference.
    DocumentReference,
    /// Identical file content hash.
    IdenticalFileHash,
    /// Explicit wiki/markdown link.
    ExplicitLink,
    /// User-configured linking rule.
    UserRule,
    /// Optional deterministic text similarity.
    TextSimilarity,
}

/// Provenance distinguishing protected manual links from regenerable automatic links (spec.md 10.4 & 10.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "origin", rename_all = "snake_case")]
pub enum EdgeOrigin {
    /// Created manually by the user; MUST NOT be deleted by auto-indexing or auto-link refreshes.
    Manual,
    /// Created automatically with recorded rule and provenance source.
    Auto {
        /// Rule that created the edge.
        rule: AutoLinkRule,
        /// Non-sensitive provenance identifier (e.g. rule ID or parser name).
        source: String,
    },
}

/// Knowledge graph node model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphNode {
    /// Unique node ID.
    pub id: NodeId,
    /// Node kind.
    pub kind: NodeKind,
    /// Display title.
    pub title: String,
    /// Optional linked file record ID.
    pub file_id: Option<FileId>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// Knowledge graph edge model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphEdge {
    /// Unique edge ID.
    pub id: EdgeId,
    /// Source node ID.
    pub source: NodeId,
    /// Target node ID.
    pub target: NodeId,
    /// Relation kind.
    pub kind: EdgeKind,
    /// Manual vs automatic origin and provenance.
    pub origin: EdgeOrigin,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

impl GraphEdge {
    /// Returns true if this edge is user-created and protected from automatic link refresh (spec.md 10.5).
    #[must_use]
    pub const fn is_protected_from_auto_refresh(&self) -> bool {
        matches!(self.origin, EdgeOrigin::Manual)
    }

    /// Validates edge invariants (no empty auto provenance, no self-loop).
    pub fn validate(&self) -> AtlasResult<()> {
        if self.source == self.target {
            return Err(AtlasError::Validation(
                "graph edge cannot connect a node to itself".to_owned(),
            ));
        }
        if let EdgeOrigin::Auto { source, .. } = &self.origin {
            if source.trim().is_empty() {
                return Err(AtlasError::Validation(
                    "automatic edge must record a non-empty provenance source (spec.md 10.4)"
                        .to_owned(),
                ));
            }
        }
        Ok(())
    }
}

/// 2D coordinates for a node in the knowledge graph viewport (spec.md 10.6 & 18.3).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NodePosition2D {
    /// Node identifier.
    pub node_id: NodeId,
    /// Horizontal coordinate.
    pub x: f64,
    /// Vertical coordinate.
    pub y: f64,
}

/// Saved 2D viewport and layout state for progressive rendering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphLayoutSnapshot {
    /// Viewport pan X offset.
    pub pan_x: f64,
    /// Viewport pan Y offset.
    pub pan_y: f64,
    /// Viewport zoom factor (> 0.0).
    pub zoom: f64,
    /// Persisted node positions.
    pub positions: Vec<NodePosition2D>,
}

/// Node management contract.
#[async_trait]
pub trait NodeManager: Send + Sync {
    /// Creates or updates a graph node.
    async fn upsert_node(&self, node: &GraphNode) -> AtlasResult<()>;

    /// Retrieves a node by ID.
    async fn get_node(&self, id: NodeId) -> AtlasResult<Option<GraphNode>>;

    /// Deletes a node and its incident edges.
    async fn remove_node(&self, id: NodeId) -> AtlasResult<()>;
}

/// Edge management contract enforcing manual-link preservation.
#[async_trait]
pub trait EdgeManager: Send + Sync {
    /// Creates a manual or automatic edge after validation.
    async fn create_edge(&self, edge: &GraphEdge) -> AtlasResult<()>;

    /// Lists all edges connected to `node_id`.
    async fn edges_for_node(&self, node_id: NodeId) -> AtlasResult<Vec<GraphEdge>>;

    /// Removes only automatic edges matching `rule`, preserving every [`EdgeOrigin::Manual`] edge.
    async fn clear_auto_edges(&self, rule: AutoLinkRule) -> AtlasResult<u64>;
}

/// Automatic linking engine contract (spec.md 10.4).
#[async_trait]
pub trait AutoLinkEngine: Send + Sync {
    /// Recomputes automatic links without deleting user-created manual edges.
    async fn recompute_auto_links(&self) -> AtlasResult<u64>;
}

/// Layout persistence contract separating layout calculation from UI rendering (spec.md 10.6 & 18.3).
#[async_trait]
pub trait GraphLayoutStore: Send + Sync {
    /// Saves a 2D graph layout snapshot.
    async fn save_layout(&self, layout: &GraphLayoutSnapshot) -> AtlasResult<()>;

    /// Loads the most recently saved 2D graph layout snapshot.
    async fn load_layout(&self) -> AtlasResult<Option<GraphLayoutSnapshot>>;
}

/// Atlas Graph module implementation registered with [`atlas_core::ModuleRegistry`].
#[derive(Debug, Default)]
pub struct GraphModule {
    running: bool,
}

impl GraphModule {
    /// Creates a new uninitialized [`GraphModule`].
    #[must_use]
    pub const fn new() -> Self {
        Self { running: false }
    }
}

#[async_trait]
impl Module for GraphModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: ModuleId::Graph,
            name: "Atlas Graph",
            version: env!("CARGO_PKG_VERSION"),
            description: "2D knowledge graph nodes, edges, auto/manual linking, and layout",
        }
    }

    async fn init(&mut self, _ctx: ModuleContext) -> AtlasResult<()> {
        self.running = true;
        tracing::info!("atlas-graph module initialized");
        Ok(())
    }

    async fn shutdown(&mut self) -> AtlasResult<()> {
        self.running = false;
        Ok(())
    }

    fn health_check(&self) -> ModuleHealth {
        if self.running {
            ModuleHealth::Running
        } else {
            ModuleHealth::Stopped
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atlas_core::{AppConfig, AppState};

    use super::*;

    #[test]
    fn manual_edges_are_protected_and_provenance_is_validated() {
        let a = NodeId::new();
        let b = NodeId::new();

        let manual = GraphEdge {
            id: EdgeId::new(),
            source: a,
            target: b,
            kind: EdgeKind::UserDefined,
            origin: EdgeOrigin::Manual,
            created_at: Utc::now(),
        };
        assert!(manual.is_protected_from_auto_refresh());
        assert!(manual.validate().is_ok());

        let auto_valid = GraphEdge {
            id: EdgeId::new(),
            source: a,
            target: b,
            kind: EdgeKind::Contains,
            origin: EdgeOrigin::Auto {
                rule: AutoLinkRule::FolderHierarchy,
                source: "indexer.folder_hierarchy".to_owned(),
            },
            created_at: Utc::now(),
        };
        assert!(!auto_valid.is_protected_from_auto_refresh());
        assert!(auto_valid.validate().is_ok());

        let auto_missing_provenance = GraphEdge {
            origin: EdgeOrigin::Auto {
                rule: AutoLinkRule::CommonTag,
                source: "   ".to_owned(),
            },
            ..auto_valid.clone()
        };
        assert!(auto_missing_provenance.validate().is_err());

        let self_loop = GraphEdge {
            source: a,
            target: a,
            ..manual
        };
        assert!(self_loop.validate().is_err());
    }

    #[tokio::test]
    async fn graph_module_lifecycle() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(AppConfig::for_data_dir(dir.path())).expect("state");
        state
            .register_module(Box::new(GraphModule::new()))
            .await
            .expect("register");
        let results = state.start().await.expect("start");
        assert!(results[0].1.is_ok());
        assert_eq!(
            state.module_status(&ModuleId::Graph).await,
            Some(ModuleHealth::Running)
        );
        state.shutdown(Duration::from_secs(1)).await.expect("stop");
        assert_eq!(
            state.module_status(&ModuleId::Graph).await,
            Some(ModuleHealth::Stopped)
        );
    }

    #[tokio::test]
    async fn concurrent_on_file_indexed_creates_single_folder_node_without_races() {
        use std::path::PathBuf;

        use atlas_indexer::GraphIndexSink;
        use atlas_storage::{FileRecord, MetadataStore, SqliteStorage, StorageBackend};

        let storage = SqliteStorage::open_in_memory().expect("sqlite");
        storage.initialize().await.expect("init");
        let service = SqliteGraphService::new(storage.clone());

        let mut files = Vec::new();
        for i in 0..8 {
            let rec = FileRecord {
                id: FileId::new(),
                path: PathBuf::from(format!("/workspace/shared_dir/doc_{i}.md")),
                name: format!("doc_{i}.md"),
                extension: Some("md".to_owned()),
                size_bytes: 128,
                content_hash: None,
                modified_at: Some(Utc::now()),
                indexed_at: Some(Utc::now()),
                is_missing: false,
            };
            storage.upsert_file(&rec).await.expect("upsert file");
            files.push(rec);
        }

        let mut handles = Vec::new();
        for file in files {
            let svc = service.clone();
            handles.push(tokio::spawn(async move {
                svc.on_file_indexed(&file).await.expect("on_file_indexed");
            }));
        }
        for h in handles {
            h.await.expect("join");
        }

        let nodes = service.list_all_nodes().await.expect("list nodes");
        let folders: Vec<_> = nodes
            .iter()
            .filter(|n| n.kind == NodeKind::Folder)
            .collect();
        let file_nodes: Vec<_> = nodes.iter().filter(|n| n.kind == NodeKind::File).collect();
        assert_eq!(folders.len(), 1, "expected exactly one shared Folder node");
        assert_eq!(file_nodes.len(), 8, "expected eight distinct File nodes");

        let folder_edges = service
            .edges_for_node(folders[0].id)
            .await
            .expect("folder edges");
        assert_eq!(folder_edges.len(), 8);
    }
}
