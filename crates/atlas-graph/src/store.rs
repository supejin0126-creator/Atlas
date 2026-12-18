//! SQLite-backed knowledge graph persistence, filtered/paginated queries, layout storage,
//! and [`atlas_indexer::GraphIndexSink`] integration (spec.md 10.2–10.6 & 18.3).

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use atlas_core::{
    AtlasError, AtlasEvent, AtlasResult, EdgeId, EventBus, FileId, ModuleId, NodeId, TagId,
};
use atlas_indexer::GraphIndexSink;
use atlas_storage::{
    EdgeRecord, FileRecord, GraphStore, MetadataStore, NodeRecord, SqliteStorage, UserSettingRecord,
};

use crate::{
    AutoLinkRule, EdgeKind, EdgeManager, EdgeOrigin, GraphEdge, GraphLayoutSnapshot,
    GraphLayoutStore, GraphNode, NodeKind, NodeManager,
};

/// Setting key under `user_settings` for persisted 2D graph layout snapshots.
pub const GRAPH_LAYOUT_SETTING_KEY: &str = "atlas.graph.layout.v1";

/// Filter criteria for querying knowledge graph nodes (spec.md 10.6).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeFilter {
    /// Restrict results to these node kinds (empty means all kinds).
    pub kinds: Vec<NodeKind>,
    /// Case-insensitive substring match against node titles.
    pub title_contains: Option<String>,
    /// Require nodes to carry all specified tags.
    pub tag_ids: Vec<TagId>,
}

/// Knowledge graph service backed by [`SqliteStorage`].
#[derive(Debug, Clone)]
pub struct SqliteGraphService {
    storage: SqliteStorage,
    events: Option<EventBus>,
    sync_lock: Arc<Mutex<()>>,
}

impl SqliteGraphService {
    /// Creates a new graph service backed by `storage`.
    #[must_use]
    pub fn new(storage: SqliteStorage) -> Self {
        Self {
            storage,
            events: None,
            sync_lock: Arc::new(Mutex::new(())),
        }
    }

    /// Attaches an [`EventBus`] for publishing [`AtlasEvent::GraphUpdated`] notifications.
    #[must_use]
    pub fn with_events(mut self, events: EventBus) -> Self {
        self.events = Some(events);
        self
    }

    /// Returns a reference to the underlying [`SqliteStorage`].
    #[must_use]
    pub fn storage(&self) -> &SqliteStorage {
        &self.storage
    }

    /// Creates and persists a protected manual edge (`EdgeOrigin::Manual`, spec.md 10.5).
    pub async fn create_manual_edge(
        &self,
        source: NodeId,
        target: NodeId,
        kind: EdgeKind,
    ) -> AtlasResult<GraphEdge> {
        let edge = GraphEdge {
            id: EdgeId::new(),
            source,
            target,
            kind,
            origin: EdgeOrigin::Manual,
            created_at: Utc::now(),
        };
        self.create_edge(&edge).await?;
        Ok(edge)
    }

    /// Deletes a single edge by ID.
    pub async fn remove_edge(&self, id: EdgeId) -> AtlasResult<bool> {
        self.storage.delete_edge(id).await
    }

    /// Lists all graph nodes stored in SQLite.
    pub async fn list_all_nodes(&self) -> AtlasResult<Vec<GraphNode>> {
        let records = self.storage.list_nodes(None).await?;
        records.into_iter().map(record_to_node).collect()
    }

    /// Lists graph nodes matching `filter` with pagination (`limit` and `offset`).
    pub async fn list_nodes_filtered(
        &self,
        filter: &NodeFilter,
        limit: usize,
        offset: usize,
    ) -> AtlasResult<Vec<GraphNode>> {
        if limit == 0 {
            return Err(AtlasError::Validation(
                "node query limit must be >= 1".to_owned(),
            ));
        }

        let mut allowed_by_tags: Option<HashSet<NodeId>> = None;
        for tag_id in &filter.tag_ids {
            let tagged_nodes: HashSet<NodeId> = self
                .storage
                .nodes_for_tag(*tag_id)
                .await?
                .into_iter()
                .collect();
            allowed_by_tags = Some(match allowed_by_tags {
                None => tagged_nodes,
                Some(prev) => prev.intersection(&tagged_nodes).copied().collect(),
            });
        }

        let needle = filter.title_contains.as_deref().map(str::to_lowercase);
        let all_records = self.storage.list_nodes(None).await?;
        let mut matched = Vec::new();

        for rec in all_records {
            let node = record_to_node(rec)?;
            if !filter.kinds.is_empty() && !filter.kinds.contains(&node.kind) {
                continue;
            }
            if let Some(ref sub) = needle {
                if !node.title.to_lowercase().contains(sub) {
                    continue;
                }
            }
            if let Some(ref tag_set) = allowed_by_tags {
                if !tag_set.contains(&node.id) {
                    continue;
                }
            }
            matched.push(node);
        }

        Ok(matched.into_iter().skip(offset).take(limit).collect())
    }

    /// Lists all edges across all graph nodes (deduplicated and sorted chronologically).
    pub async fn list_all_edges(&self) -> AtlasResult<Vec<GraphEdge>> {
        let nodes = self.storage.list_nodes(None).await?;
        let mut seen = HashSet::new();
        let mut edges = Vec::new();

        for node in nodes {
            for rec in self.storage.edges_for_node(node.id).await? {
                if seen.insert(rec.id) {
                    edges.push(record_to_edge(rec)?);
                }
            }
        }
        edges.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(edges)
    }

    /// Returns a paginated slice of graph edges for progressive rendering.
    pub async fn list_edges_page(
        &self,
        limit: usize,
        offset: usize,
    ) -> AtlasResult<Vec<GraphEdge>> {
        if limit == 0 {
            return Err(AtlasError::Validation(
                "edge page limit must be >= 1".to_owned(),
            ));
        }
        let all = self.list_all_edges().await?;
        Ok(all.into_iter().skip(offset).take(limit).collect())
    }

    /// Finds a node linked to `file_id`, if any.
    pub async fn find_node_by_file_id(&self, file_id: FileId) -> AtlasResult<Option<GraphNode>> {
        let records = self.storage.list_nodes(None).await?;
        for rec in records {
            if rec.file_id == Some(file_id) {
                return Ok(Some(record_to_node(rec)?));
            }
        }
        Ok(None)
    }

    pub(crate) fn sync_lock(&self) -> &Arc<Mutex<()>> {
        &self.sync_lock
    }

    pub(crate) fn publish_graph_updated(&self, nodes_changed: u64, edges_changed: u64) {
        if let Some(bus) = &self.events {
            bus.publish(
                ModuleId::Graph,
                AtlasEvent::GraphUpdated {
                    nodes_changed,
                    edges_changed,
                },
            );
        }
    }
}

#[async_trait]
impl NodeManager for SqliteGraphService {
    async fn upsert_node(&self, node: &GraphNode) -> AtlasResult<()> {
        if node.title.trim().is_empty() {
            return Err(AtlasError::Validation(
                "graph node title must not be empty".to_owned(),
            ));
        }
        let record = NodeRecord {
            id: node.id,
            kind: node_kind_to_slug(node.kind).to_owned(),
            title: node.title.clone(),
            file_id: node.file_id,
            created_at: node.created_at,
            updated_at: Utc::now(),
        };
        self.storage.upsert_node(&record).await?;
        self.publish_graph_updated(1, 0);
        Ok(())
    }

    async fn get_node(&self, id: NodeId) -> AtlasResult<Option<GraphNode>> {
        self.storage
            .get_node(id)
            .await?
            .map(record_to_node)
            .transpose()
    }

    async fn remove_node(&self, id: NodeId) -> AtlasResult<()> {
        let deleted = self.storage.delete_node(id).await?;
        if deleted {
            self.publish_graph_updated(1, 0);
        }
        Ok(())
    }
}

#[async_trait]
impl EdgeManager for SqliteGraphService {
    async fn create_edge(&self, edge: &GraphEdge) -> AtlasResult<()> {
        edge.validate()?;
        let (is_manual, provenance) = match &edge.origin {
            EdgeOrigin::Manual => (true, None),
            EdgeOrigin::Auto { rule, source } => (false, Some(encode_provenance(*rule, source))),
        };
        let record = EdgeRecord {
            id: edge.id,
            source_node_id: edge.source,
            target_node_id: edge.target,
            kind: edge_kind_to_slug(edge.kind).to_owned(),
            is_manual,
            provenance,
            created_at: edge.created_at,
        };
        self.storage.upsert_edge(&record).await?;
        self.publish_graph_updated(0, 1);
        Ok(())
    }

    async fn edges_for_node(&self, node_id: NodeId) -> AtlasResult<Vec<GraphEdge>> {
        let records = self.storage.edges_for_node(node_id).await?;
        records.into_iter().map(record_to_edge).collect()
    }

    async fn clear_auto_edges(&self, rule: AutoLinkRule) -> AtlasResult<u64> {
        let prefix = format!("{}:", auto_link_rule_to_slug(rule));
        let all_edges = self.list_all_edges().await?;
        let mut deleted: u64 = 0;

        for edge in all_edges {
            // Strictly enforces spec.md 10.5: manual edges are NEVER deleted.
            if edge.is_protected_from_auto_refresh() {
                continue;
            }
            if let EdgeOrigin::Auto {
                rule: edge_rule,
                source,
            } = &edge.origin
            {
                let encoded = encode_provenance(*edge_rule, source);
                if (*edge_rule == rule || encoded.starts_with(&prefix))
                    && self.storage.delete_edge(edge.id).await?
                {
                    deleted += 1;
                }
            }
        }
        if deleted > 0 {
            self.publish_graph_updated(0, deleted);
        }
        Ok(deleted)
    }
}

#[async_trait]
impl GraphLayoutStore for SqliteGraphService {
    async fn save_layout(&self, layout: &GraphLayoutSnapshot) -> AtlasResult<()> {
        validate_layout_snapshot(layout)?;
        let value_json = serde_json::to_string(layout)
            .map_err(|e| AtlasError::Storage(format!("failed to serialize graph layout: {e}")))?;
        self.storage
            .set_setting(&UserSettingRecord {
                key: GRAPH_LAYOUT_SETTING_KEY.to_owned(),
                value_json,
                updated_at: Utc::now(),
            })
            .await
    }

    async fn load_layout(&self) -> AtlasResult<Option<GraphLayoutSnapshot>> {
        let Some(setting) = self.storage.get_setting(GRAPH_LAYOUT_SETTING_KEY).await? else {
            return Ok(None);
        };
        let snapshot: GraphLayoutSnapshot =
            serde_json::from_str(&setting.value_json).map_err(|e| {
                AtlasError::Storage(format!("corrupt persisted graph layout JSON: {e}"))
            })?;
        validate_layout_snapshot(&snapshot)?;
        Ok(Some(snapshot))
    }
}

#[async_trait]
impl GraphIndexSink for SqliteGraphService {
    async fn on_file_indexed(&self, file: &FileRecord) -> AtlasResult<()> {
        // Serialize file/folder lookup-and-create across concurrent indexer workers
        // so simultaneous files in the same folder never create duplicate Folder nodes.
        let _guard = self.sync_lock.lock().await;
        let now = Utc::now();
        let file_node = match self.find_node_by_file_id(file.id).await? {
            Some(mut existing) => {
                existing.title = file.name.clone();
                self.upsert_node(&existing).await?;
                existing
            }
            None => {
                let created = GraphNode {
                    id: NodeId::new(),
                    kind: NodeKind::File,
                    title: file.name.clone(),
                    file_id: Some(file.id),
                    created_at: now,
                };
                self.upsert_node(&created).await?;
                created
            }
        };

        // Link to parent Folder node via auto FolderHierarchy edge without touching manual edges.
        if let Some(parent) = file.path.parent() {
            let parent_label = parent.to_string_lossy().into_owned();
            if !parent_label.trim().is_empty() {
                let folder_nodes = self.storage.list_nodes(Some("folder")).await?;
                let folder_id = if let Some(existing) =
                    folder_nodes.into_iter().find(|n| n.title == parent_label)
                {
                    existing.id
                } else {
                    let folder = GraphNode {
                        id: NodeId::new(),
                        kind: NodeKind::Folder,
                        title: parent_label,
                        file_id: None,
                        created_at: now,
                    };
                    let id = folder.id;
                    self.upsert_node(&folder).await?;
                    id
                };

                let existing_edges = self.edges_for_node(file_node.id).await?;
                // Prune stale automatic FolderHierarchy edges if the file moved to a different folder,
                // strictly preserving manual edges (spec.md 10.5).
                for edge in &existing_edges {
                    if !edge.is_protected_from_auto_refresh()
                        && edge.target == file_node.id
                        && edge.source != folder_id
                        && matches!(
                            edge.origin,
                            EdgeOrigin::Auto {
                                rule: AutoLinkRule::FolderHierarchy,
                                ..
                            }
                        )
                    {
                        let _ = self.storage.delete_edge(edge.id).await?;
                    }
                }
                let already_linked = existing_edges.iter().any(|e| {
                    e.source == folder_id
                        && e.target == file_node.id
                        && e.kind == EdgeKind::Contains
                });
                if !already_linked && folder_id != file_node.id {
                    self.create_edge(&GraphEdge {
                        id: EdgeId::new(),
                        source: folder_id,
                        target: file_node.id,
                        kind: EdgeKind::Contains,
                        origin: EdgeOrigin::Auto {
                            rule: AutoLinkRule::FolderHierarchy,
                            source: "indexer.folder_hierarchy".to_owned(),
                        },
                        created_at: now,
                    })
                    .await?;
                }
            }
        }

        Ok(())
    }

    async fn on_file_removed(&self, file_id: FileId) -> AtlasResult<()> {
        let _guard = self.sync_lock.lock().await;
        // Remove only automatic edges touching the removed file's node; preserve all manual links (spec.md 10.5).
        let Some(node) = self.find_node_by_file_id(file_id).await? else {
            return Ok(());
        };
        let edges = self.edges_for_node(node.id).await?;
        let mut removed: u64 = 0;
        for edge in edges {
            if !edge.is_protected_from_auto_refresh() && self.storage.delete_edge(edge.id).await? {
                removed += 1;
            }
        }
        if removed > 0 {
            self.publish_graph_updated(0, removed);
        }
        Ok(())
    }
}

/// Validates that all coordinates and zoom values in a [`GraphLayoutSnapshot`] are finite and valid.
pub fn validate_layout_snapshot(layout: &GraphLayoutSnapshot) -> AtlasResult<()> {
    if !layout.pan_x.is_finite() || !layout.pan_y.is_finite() {
        return Err(AtlasError::Validation(
            "graph layout pan_x and pan_y must be finite numbers".to_owned(),
        ));
    }
    if !layout.zoom.is_finite() || layout.zoom <= 0.0 {
        return Err(AtlasError::Validation(
            "graph layout zoom must be finite and > 0.0".to_owned(),
        ));
    }
    for pos in &layout.positions {
        if !pos.x.is_finite() || !pos.y.is_finite() {
            return Err(AtlasError::Validation(format!(
                "node '{}' has non-finite 2D coordinates",
                pos.node_id
            )));
        }
    }
    Ok(())
}

/// Converts [`NodeKind`] to its SQLite slug.
#[must_use]
pub const fn node_kind_to_slug(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::File => "file",
        NodeKind::Folder => "folder",
        NodeKind::Document => "document",
        NodeKind::Note => "note",
        NodeKind::Tag => "tag",
        NodeKind::Collection => "collection",
    }
}

/// Parses a SQLite node kind slug into [`NodeKind`].
pub fn slug_to_node_kind(slug: &str) -> AtlasResult<NodeKind> {
    match slug {
        "file" => Ok(NodeKind::File),
        "folder" => Ok(NodeKind::Folder),
        "document" => Ok(NodeKind::Document),
        "note" => Ok(NodeKind::Note),
        "tag" => Ok(NodeKind::Tag),
        "collection" => Ok(NodeKind::Collection),
        other => Err(AtlasError::Storage(format!(
            "corrupt node kind '{other}' in storage"
        ))),
    }
}

/// Converts [`EdgeKind`] to its SQLite slug.
#[must_use]
pub const fn edge_kind_to_slug(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::Related => "related",
        EdgeKind::Contains => "contains",
        EdgeKind::References => "references",
        EdgeKind::ParentOf => "parent_of",
        EdgeKind::ChildOf => "child_of",
        EdgeKind::TaggedWith => "tagged_with",
        EdgeKind::UserDefined => "user_defined",
    }
}

/// Parses a SQLite edge kind slug into [`EdgeKind`].
pub fn slug_to_edge_kind(slug: &str) -> AtlasResult<EdgeKind> {
    match slug {
        "related" => Ok(EdgeKind::Related),
        "contains" => Ok(EdgeKind::Contains),
        "references" => Ok(EdgeKind::References),
        "parent_of" => Ok(EdgeKind::ParentOf),
        "child_of" => Ok(EdgeKind::ChildOf),
        "tagged_with" => Ok(EdgeKind::TaggedWith),
        "user_defined" => Ok(EdgeKind::UserDefined),
        other => Err(AtlasError::Storage(format!(
            "corrupt edge kind '{other}' in storage"
        ))),
    }
}

/// Converts [`AutoLinkRule`] to its stable provenance prefix slug.
#[must_use]
pub const fn auto_link_rule_to_slug(rule: AutoLinkRule) -> &'static str {
    match rule {
        AutoLinkRule::FolderHierarchy => "folder_hierarchy",
        AutoLinkRule::CommonTag => "common_tag",
        AutoLinkRule::DocumentReference => "document_reference",
        AutoLinkRule::IdenticalFileHash => "identical_file_hash",
        AutoLinkRule::ExplicitLink => "explicit_link",
        AutoLinkRule::UserRule => "user_rule",
        AutoLinkRule::TextSimilarity => "text_similarity",
    }
}

/// Parses an [`AutoLinkRule`] provenance prefix slug.
#[must_use]
pub fn slug_to_auto_link_rule(slug: &str) -> Option<AutoLinkRule> {
    match slug {
        "folder_hierarchy" => Some(AutoLinkRule::FolderHierarchy),
        "common_tag" => Some(AutoLinkRule::CommonTag),
        "document_reference" => Some(AutoLinkRule::DocumentReference),
        "identical_file_hash" => Some(AutoLinkRule::IdenticalFileHash),
        "explicit_link" => Some(AutoLinkRule::ExplicitLink),
        "user_rule" => Some(AutoLinkRule::UserRule),
        "text_similarity" => Some(AutoLinkRule::TextSimilarity),
        _ => None,
    }
}

/// Encodes `(rule, source)` into a reversible provenance string persisted in SQLite `edges.provenance`.
#[must_use]
pub fn encode_provenance(rule: AutoLinkRule, source: &str) -> String {
    format!("{}:{}", auto_link_rule_to_slug(rule), source.trim())
}

/// Decodes a persisted `edges.provenance` string back into `(AutoLinkRule, source)`.
#[must_use]
pub fn decode_provenance(raw: &str) -> (AutoLinkRule, String) {
    if let Some((prefix, rest)) = raw.split_once(':') {
        if let Some(rule) = slug_to_auto_link_rule(prefix) {
            return (rule, rest.to_owned());
        }
    }
    (AutoLinkRule::UserRule, raw.to_owned())
}

fn record_to_node(rec: NodeRecord) -> AtlasResult<GraphNode> {
    Ok(GraphNode {
        id: rec.id,
        kind: slug_to_node_kind(&rec.kind)?,
        title: rec.title,
        file_id: rec.file_id,
        created_at: rec.created_at,
    })
}

fn record_to_edge(rec: EdgeRecord) -> AtlasResult<GraphEdge> {
    let origin = if rec.is_manual {
        EdgeOrigin::Manual
    } else {
        let raw_prov = rec
            .provenance
            .unwrap_or_else(|| "user_rule:unknown".to_owned());
        let (rule, source) = decode_provenance(&raw_prov);
        EdgeOrigin::Auto { rule, source }
    };
    Ok(GraphEdge {
        id: rec.id,
        source: rec.source_node_id,
        target: rec.target_node_id,
        kind: slug_to_edge_kind(&rec.kind)?,
        origin,
        created_at: rec.created_at,
    })
}
