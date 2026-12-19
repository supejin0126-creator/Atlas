//! Knowledge Graph, Unified Search, Collections & Tags, and Indexing Monitor commands
//! on [`AtlasRuntime`].

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

use chrono::Utc;

use atlas_core::{CollectionId, EdgeId, FileId, NodeId, TagId};
use atlas_graph::{
    auto_link_rule_to_slug, compute_layout_2d, edge_kind_to_slug, node_kind_to_slug,
    slug_to_edge_kind, slug_to_node_kind, AutoLinkEngine, EdgeManager, EdgeOrigin,
    ForceLayoutConfig, GraphEdge, GraphLayoutSnapshot, GraphLayoutStore, GraphNode, NodeFilter,
    NodeKind, NodeManager, NodePosition2D,
};
use atlas_indexer::{IndexJobStatus, IndexingController};
use atlas_search::{
    slug_to_target, target_to_slug, SearchEngine, SearchFilter, SearchQuery, SearchSort,
};
use atlas_storage::{CollectionRecord, GraphStore, MetadataStore, TagRecord};

use crate::dto::{
    AddedResponse, CollectionAddItemRequest, CollectionDto, CollectionItemDto,
    CollectionItemsRequest, CollectionRemoveItemRequest, CollectionsCreateRequest,
    CollectionsListDto, ConfirmIdDeleteRequest, DeletedResponse, GraphAddManualEdgeRequest,
    GraphComputeLayoutRequest, GraphCreateNodeRequest, GraphDeleteEdgeRequest,
    GraphDeleteNodeRequest, GraphEdgeDto, GraphNodeDto, GraphSaveLayoutRequest,
    GraphSaveLayoutResponse, GraphSnapshotDto, GraphSnapshotRequest, IndexingProgressDto,
    IndexingStartRequest, IndexingVerifyResponse, RecomputeAutoLinksResponse, SearchHitDto,
    SearchQueryRequest, SearchRebuildResponse, SearchResponseDto, TagDto, TagsCreateRequest,
};
use crate::error::{parse_uuid, require_consent, ApiError, ApiResult};
use crate::runtime::{AtlasRuntime, SETTING_GRAPH_PINNED};

const DEFAULT_MAX_GRAPH_NODES: usize = 250;

impl AtlasRuntime {
    // -----------------------------------------------------------------------
    // 4. Knowledge Graph
    // -----------------------------------------------------------------------

    /// Returns a filtered, progressively capped 2D knowledge graph snapshot with
    /// persisted or deterministic force-directed coordinates.
    pub async fn graph_get_snapshot(
        &self,
        req: GraphSnapshotRequest,
    ) -> ApiResult<GraphSnapshotDto> {
        let mut kinds = Vec::new();
        if let Some(raw_kinds) = req.node_kinds {
            for k in raw_kinds {
                let parsed = slug_to_node_kind(&k)?;
                kinds.push(parsed);
            }
        }
        let filter = NodeFilter {
            kinds,
            title_contains: req
                .query
                .and_then(|q| (!q.trim().is_empty()).then(|| q.trim().to_owned())),
            tag_ids: Vec::new(),
        };

        let all_matching = self
            .inner
            .graph
            .list_nodes_filtered(&filter, 10_000, 0)
            .await?;
        let total_nodes = all_matching.len();
        let cap = req.max_nodes.unwrap_or(DEFAULT_MAX_GRAPH_NODES).max(1);
        let truncated = total_nodes > cap;
        let visible_nodes: Vec<GraphNode> = all_matching.into_iter().take(cap).collect();
        let visible_ids: HashSet<NodeId> = visible_nodes.iter().map(|n| n.id).collect();

        let mut unique_edges: HashMap<EdgeId, GraphEdge> = HashMap::new();
        for node in &visible_nodes {
            for edge in self.inner.graph.edges_for_node(node.id).await? {
                if visible_ids.contains(&edge.source) && visible_ids.contains(&edge.target) {
                    unique_edges.insert(edge.id, edge);
                }
            }
        }
        let edges_vec: Vec<GraphEdge> = unique_edges.into_values().collect();
        let total_edges = edges_vec.len();

        let saved_positions: HashMap<NodeId, (f64, f64)> = self
            .inner
            .graph
            .load_layout()
            .await?
            .map(|snap| {
                snap.positions
                    .into_iter()
                    .map(|p| (p.node_id, (p.x, p.y)))
                    .collect()
            })
            .unwrap_or_default();

        // Compute deterministic fallback coordinates for nodes lacking persisted positions.
        let computed_positions: HashMap<NodeId, (f64, f64)> = if visible_nodes
            .iter()
            .any(|n| !saved_positions.contains_key(&n.id))
        {
            let positions = compute_layout_2d(
                &visible_nodes,
                &edges_vec,
                None,
                &ForceLayoutConfig::default(),
            )?;
            positions
                .into_iter()
                .map(|p| (p.node_id, (p.x, p.y)))
                .collect()
        } else {
            HashMap::new()
        };

        let pinned_set = self.inner.settings.read().await.pinned_graph_nodes.clone();

        let nodes_dto = visible_nodes
            .into_iter()
            .map(|n| {
                let (x, y) = saved_positions
                    .get(&n.id)
                    .or_else(|| computed_positions.get(&n.id))
                    .copied()
                    .unwrap_or((0.0, 0.0));
                GraphNodeDto {
                    id: n.id.to_string(),
                    kind: node_kind_to_slug(n.kind).to_owned(),
                    label: n.title,
                    target_ref: n.file_id.map(|f| f.to_string()),
                    x,
                    y,
                    pinned: pinned_set.contains(&n.id),
                }
            })
            .collect();

        let edges_dto = edges_vec.into_iter().map(graph_edge_to_dto).collect();

        Ok(GraphSnapshotDto {
            nodes: nodes_dto,
            edges: edges_dto,
            total_nodes,
            total_edges,
            truncated,
        })
    }

    /// Creates a new knowledge graph node.
    pub async fn graph_create_node(&self, req: GraphCreateNodeRequest) -> ApiResult<GraphNodeDto> {
        let kind = slug_to_node_kind(&req.kind)?;
        let label = req.label.trim();
        if label.is_empty() {
            return Err(ApiError::validation("graph node label must not be empty"));
        }
        let file_id = match req.target_ref.as_deref() {
            Some(raw) if !raw.trim().is_empty() => {
                Some(FileId::from_uuid(parse_uuid(raw, "target_ref")?))
            }
            _ => None,
        };
        let node = GraphNode {
            id: NodeId::new(),
            kind,
            title: label.to_owned(),
            file_id,
            created_at: Utc::now(),
        };
        self.inner.graph.upsert_node(&node).await?;
        Ok(GraphNodeDto {
            id: node.id.to_string(),
            kind: node_kind_to_slug(node.kind).to_owned(),
            label: node.title,
            target_ref: node.file_id.map(|f| f.to_string()),
            x: 0.0,
            y: 0.0,
            pinned: false,
        })
    }

    /// Deletes a graph node after explicit confirmation.
    pub async fn graph_delete_node(
        &self,
        req: GraphDeleteNodeRequest,
    ) -> ApiResult<DeletedResponse> {
        let _consent = require_consent("delete_graph_node", req.confirmed)?;
        let id = NodeId::from_uuid(parse_uuid(&req.node_id, "node_id")?);
        self.inner.graph.remove_node(id).await?;
        self.inner
            .settings
            .write()
            .await
            .pinned_graph_nodes
            .remove(&id);
        Ok(DeletedResponse { deleted: true })
    }

    /// Creates a protected manual edge (`EdgeOrigin::Manual`, spec.md 10.5).
    pub async fn graph_add_manual_edge(
        &self,
        req: GraphAddManualEdgeRequest,
    ) -> ApiResult<GraphEdgeDto> {
        let source = NodeId::from_uuid(parse_uuid(&req.source_id, "source_id")?);
        let target = NodeId::from_uuid(parse_uuid(&req.target_id, "target_id")?);
        let kind = slug_to_edge_kind(&req.kind)?;
        let edge = self
            .inner
            .graph
            .create_manual_edge(source, target, kind)
            .await?;
        Ok(graph_edge_to_dto(edge))
    }

    /// Deletes a graph edge after explicit confirmation.
    pub async fn graph_delete_edge(
        &self,
        req: GraphDeleteEdgeRequest,
    ) -> ApiResult<DeletedResponse> {
        let _consent = require_consent("delete_graph_edge", req.confirmed)?;
        let id = EdgeId::from_uuid(parse_uuid(&req.edge_id, "edge_id")?);
        let deleted = self.inner.graph.remove_edge(id).await?;
        Ok(DeletedResponse { deleted })
    }

    /// Recomputes deterministic local automatic links while strictly preserving manual edges.
    pub async fn graph_recompute_auto_links(&self) -> ApiResult<RecomputeAutoLinksResponse> {
        let before_edges = self.collect_all_edges().await?;
        let before_auto = before_edges
            .iter()
            .filter(|e| !e.is_protected_from_auto_refresh())
            .count() as u64;

        let added_edges = self.inner.auto_linker.recompute_auto_links().await?;

        let after_edges = self.collect_all_edges().await?;
        let after_auto = after_edges
            .iter()
            .filter(|e| !e.is_protected_from_auto_refresh())
            .count() as u64;
        let manual_edges_preserved = after_edges
            .iter()
            .filter(|e| e.is_protected_from_auto_refresh())
            .count() as u64;
        let removed_edges = before_auto.saturating_sub(after_auto.saturating_sub(added_edges));

        Ok(RecomputeAutoLinksResponse {
            added_edges,
            removed_edges,
            manual_edges_preserved,
        })
    }

    /// Persists user-adjusted 2D coordinates and pin states into SQLite.
    pub async fn graph_save_layout(
        &self,
        req: GraphSaveLayoutRequest,
    ) -> ApiResult<GraphSaveLayoutResponse> {
        let mut positions = Vec::with_capacity(req.positions.len());
        let mut pinned_nodes = HashSet::new();

        for pos in req.positions {
            let node_id = NodeId::from_uuid(parse_uuid(&pos.node_id, "node_id")?);
            if pos.pinned {
                pinned_nodes.insert(node_id);
            }
            positions.push(NodePosition2D {
                node_id,
                x: pos.x,
                y: pos.y,
            });
        }

        let saved_count = positions.len();
        let existing = self.inner.graph.load_layout().await?;
        let (pan_x, pan_y, zoom) = existing
            .map(|l| (l.pan_x, l.pan_y, l.zoom))
            .unwrap_or((0.0, 0.0, 1.0));

        self.inner
            .graph
            .save_layout(&GraphLayoutSnapshot {
                pan_x,
                pan_y,
                zoom,
                positions,
            })
            .await?;

        {
            let mut guard = self.inner.settings.write().await;
            guard.pinned_graph_nodes = pinned_nodes.clone();
        }
        let pinned_vec: Vec<NodeId> = pinned_nodes.into_iter().collect();
        if let Ok(json) = serde_json::to_string(&pinned_vec) {
            self.persist_setting(SETTING_GRAPH_PINNED, json).await?;
        }

        Ok(GraphSaveLayoutResponse { saved_count })
    }

    /// Runs deterministic 2D force-directed layout computation, persists it, and returns the updated snapshot.
    pub async fn graph_compute_layout(
        &self,
        req: GraphComputeLayoutRequest,
    ) -> ApiResult<GraphSnapshotDto> {
        let nodes = self.inner.graph.list_all_nodes().await?;
        let edges = self.collect_all_edges().await?;
        let mut cfg = ForceLayoutConfig::default();
        if let Some(w) = req.width {
            if w.is_finite() && w > 0.0 {
                cfg.width = w;
            }
        }
        if let Some(h) = req.height {
            if h.is_finite() && h > 0.0 {
                cfg.height = h;
            }
        }
        if let Some(iters) = req.iterations {
            cfg.iterations = iters.clamp(1, atlas_graph::MAX_LAYOUT_ITERATIONS);
        }
        let initial = self.inner.graph.load_layout().await?;
        let positions = compute_layout_2d(&nodes, &edges, initial.as_ref(), &cfg)?;
        let (pan_x, pan_y, zoom) = initial
            .map(|l| (l.pan_x, l.pan_y, l.zoom))
            .unwrap_or((0.0, 0.0, 1.0));
        self.inner
            .graph
            .save_layout(&GraphLayoutSnapshot {
                pan_x,
                pan_y,
                zoom,
                positions,
            })
            .await?;
        self.graph_get_snapshot(GraphSnapshotRequest::default())
            .await
    }

    async fn collect_all_edges(&self) -> ApiResult<Vec<GraphEdge>> {
        let nodes = self.inner.graph.list_all_nodes().await?;
        let mut map = HashMap::new();
        for n in nodes {
            for e in self.inner.graph.edges_for_node(n.id).await? {
                map.insert(e.id, e);
            }
        }
        Ok(map.into_values().collect())
    }

    // -----------------------------------------------------------------------
    // 5. Search
    // -----------------------------------------------------------------------

    /// Executes a unified Tantivy search across all 11 spec.md Section 9.2 targets.
    pub async fn search_query(&self, req: SearchQueryRequest) -> ApiResult<SearchResponseDto> {
        let mut targets = Vec::new();
        if let Some(raw_targets) = req.targets {
            for t in raw_targets {
                let parsed = slug_to_target(&t)
                    .ok_or_else(|| ApiError::validation(format!("unknown search target '{t}'")))?;
                targets.push(parsed);
            }
        }
        let sort = parse_search_sort(req.sort_by.as_deref())?;
        let query = SearchQuery {
            text: req.query.clone(),
            filter: SearchFilter {
                targets,
                extensions: req.extensions.unwrap_or_default(),
                min_size_bytes: req.min_size,
                max_size_bytes: req.max_size,
                ..SearchFilter::default()
            },
            sort,
            limit: req.limit.unwrap_or(50).clamp(1, 1000),
            offset: req.offset.unwrap_or(0),
        };
        query.validate()?;

        let resp = self.inner.search.search(&query).await?;
        let hits = resp
            .hits
            .into_iter()
            .map(|h| SearchHitDto {
                id: h.doc_id.clone(),
                target: target_to_slug(h.target).to_owned(),
                title: h.title,
                subtitle: None,
                path_or_ref: h.doc_id,
                extension: None,
                size_bytes: None,
                modified_at: None,
                snippet: h.preview,
                score: h.score,
            })
            .collect();

        Ok(SearchResponseDto {
            query: req.query,
            total_hits: resp.total_hits,
            elapsed_ms: resp.elapsed_ms,
            hits,
        })
    }

    /// Rebuilds the entire Tantivy search index from SQLite storage.
    pub async fn search_rebuild_index(&self) -> ApiResult<SearchRebuildResponse> {
        let started = Instant::now();
        let indexed_documents = self.inner.search.rebuild_index().await?;
        Ok(SearchRebuildResponse {
            indexed_documents,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }

    // -----------------------------------------------------------------------
    // 6. Collections & Tags
    // -----------------------------------------------------------------------

    /// Lists all collections (with item counts) and all tags.
    pub async fn collections_list(&self) -> ApiResult<CollectionsListDto> {
        let raw_cols = self.inner.storage.list_collections().await?;
        let mut collections = Vec::with_capacity(raw_cols.len());
        for c in raw_cols {
            let item_count = self.inner.storage.list_collection_nodes(c.id).await?.len();
            collections.push(CollectionDto {
                id: c.id.to_string(),
                name: c.name,
                description: c.description,
                item_count,
                created_at: c.created_at.to_rfc3339(),
            });
        }
        let tags = self
            .inner
            .storage
            .list_tags()
            .await?
            .into_iter()
            .map(|t| TagDto {
                id: t.id.to_string(),
                name: t.name,
                color: t.color,
                created_at: t.created_at.to_rfc3339(),
            })
            .collect();

        Ok(CollectionsListDto { collections, tags })
    }

    /// Creates a new collection.
    pub async fn collections_create(
        &self,
        req: CollectionsCreateRequest,
    ) -> ApiResult<CollectionDto> {
        let name = req.name.trim();
        if name.is_empty() {
            return Err(ApiError::validation("collection name must not be empty"));
        }
        let rec = CollectionRecord {
            id: CollectionId::new(),
            name: name.to_owned(),
            description: req
                .description
                .and_then(|d| (!d.trim().is_empty()).then(|| d.trim().to_owned())),
            created_at: Utc::now(),
        };
        self.inner.storage.upsert_collection(&rec).await?;
        Ok(CollectionDto {
            id: rec.id.to_string(),
            name: rec.name,
            description: rec.description,
            item_count: 0,
            created_at: rec.created_at.to_rfc3339(),
        })
    }

    /// Deletes a collection after explicit user confirmation.
    pub async fn collections_delete(
        &self,
        req: ConfirmIdDeleteRequest,
    ) -> ApiResult<DeletedResponse> {
        let _consent = require_consent("delete_collection", req.confirmed)?;
        let id = CollectionId::from_uuid(parse_uuid(&req.id, "id")?);
        let deleted = self.inner.storage.delete_collection(id).await?;
        Ok(DeletedResponse { deleted })
    }

    /// Lists all items belonging to a collection.
    pub async fn collections_list_items(
        &self,
        req: CollectionItemsRequest,
    ) -> ApiResult<Vec<CollectionItemDto>> {
        let cid = CollectionId::from_uuid(parse_uuid(&req.collection_id, "collection_id")?);
        let node_ids = self.inner.storage.list_collection_nodes(cid).await?;
        let mut items = Vec::with_capacity(node_ids.len());
        for nid in node_ids {
            if let Some(node) = self.inner.storage.get_node(nid).await? {
                let path_or_ref = if let Some(fid) = node.file_id {
                    self.inner
                        .storage
                        .get_file(fid)
                        .await?
                        .map(|f| f.path.display().to_string())
                } else {
                    None
                };
                items.push(CollectionItemDto {
                    item_id: node.id.to_string(),
                    item_kind: node.kind,
                    label: node.title,
                    path_or_ref,
                });
            }
        }
        Ok(items)
    }

    /// Adds a node (or creates a matching node if `item_id` is a label) to a collection.
    pub async fn collections_add_item(
        &self,
        req: CollectionAddItemRequest,
    ) -> ApiResult<AddedResponse> {
        let cid = CollectionId::from_uuid(parse_uuid(&req.collection_id, "collection_id")?);
        let node_id = if let Ok(uuid) = uuid::Uuid::parse_str(req.item_id.trim()) {
            let nid = NodeId::from_uuid(uuid);
            if self.inner.storage.get_node(nid).await?.is_none() {
                return Err(ApiError::new("not_found", "graph node not found"));
            }
            nid
        } else {
            let label = req.item_id.trim();
            if label.is_empty() {
                return Err(ApiError::validation("item_id must not be empty"));
            }
            let kind = slug_to_node_kind(&req.item_kind).unwrap_or(NodeKind::Note);
            let node = GraphNode {
                id: NodeId::new(),
                kind,
                title: label.to_owned(),
                file_id: None,
                created_at: Utc::now(),
            };
            self.inner.graph.upsert_node(&node).await?;
            node.id
        };
        self.inner.storage.add_collection_item(cid, node_id).await?;
        Ok(AddedResponse { added: true })
    }

    /// Removes a member node from a collection.
    pub async fn collections_remove_item(
        &self,
        req: CollectionRemoveItemRequest,
    ) -> ApiResult<crate::dto::RemovedResponse> {
        let cid = CollectionId::from_uuid(parse_uuid(&req.collection_id, "collection_id")?);
        let nid = NodeId::from_uuid(parse_uuid(&req.item_id, "item_id")?);
        let removed = self.inner.storage.remove_collection_item(cid, nid).await?;
        Ok(crate::dto::RemovedResponse { removed })
    }

    /// Creates a new tag.
    pub async fn tags_create(&self, req: TagsCreateRequest) -> ApiResult<TagDto> {
        let name = req.name.trim();
        if name.is_empty() {
            return Err(ApiError::validation("tag name must not be empty"));
        }
        let rec = TagRecord {
            id: TagId::new(),
            name: name.to_owned(),
            color: req
                .color
                .and_then(|c| (!c.trim().is_empty()).then(|| c.trim().to_owned())),
            created_at: Utc::now(),
        };
        self.inner.storage.upsert_tag(&rec).await?;
        Ok(TagDto {
            id: rec.id.to_string(),
            name: rec.name,
            color: rec.color,
            created_at: rec.created_at.to_rfc3339(),
        })
    }

    /// Deletes a tag after explicit user confirmation.
    pub async fn tags_delete(&self, req: ConfirmIdDeleteRequest) -> ApiResult<DeletedResponse> {
        let _consent = require_consent("delete_tag", req.confirmed)?;
        let id = TagId::from_uuid(parse_uuid(&req.id, "id")?);
        let deleted = self.inner.storage.delete_tag(id).await?;
        Ok(DeletedResponse { deleted })
    }

    // -----------------------------------------------------------------------
    // 10. Indexing Monitor
    // -----------------------------------------------------------------------

    /// Returns live indexing progress for the active or most recent indexing job.
    pub async fn indexing_get_status(&self) -> ApiResult<IndexingProgressDto> {
        let (job_id, roots) = {
            let guard = self.inner.settings.read().await;
            (
                guard.active_index_job,
                guard
                    .indexed_roots
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>(),
            )
        };

        if let Some(id) = job_id {
            if let Some(snap) = self.inner.indexer.job_progress(id).await? {
                return Ok(IndexingProgressDto {
                    state: index_status_to_slug(snap.status).to_owned(),
                    discovered: snap.total.unwrap_or(snap.processed),
                    processed: snap.processed,
                    skipped: 0,
                    failed: snap.failed,
                    roots,
                    watcher_active: false,
                });
            }
        }

        Ok(IndexingProgressDto {
            state: "idle".to_owned(),
            discovered: 0,
            processed: 0,
            skipped: 0,
            failed: 0,
            roots,
            watcher_active: false,
        })
    }

    /// Starts an asynchronous indexing job over requested or configured roots.
    pub async fn indexing_start(
        &self,
        req: IndexingStartRequest,
    ) -> ApiResult<IndexingProgressDto> {
        let roots: Vec<PathBuf> = match req.roots {
            Some(list) if !list.is_empty() => {
                let mut resolved = Vec::with_capacity(list.len());
                for item in list {
                    if item.trim().is_empty() {
                        return Err(ApiError::new(
                            "path_violation",
                            "indexing root path must not be empty",
                        ));
                    }
                    let path = atlas_core::validate_within_root(
                        &self.inner.root_dir,
                        Path::new(item.trim()),
                    )?;
                    resolved.push(path);
                }
                resolved
            }
            _ => {
                let persisted = self.inner.settings.read().await.indexed_roots.clone();
                let mut resolved = Vec::with_capacity(persisted.len());
                for item in persisted {
                    let path = atlas_core::validate_within_root(&self.inner.root_dir, &item)?;
                    resolved.push(path);
                }
                if resolved.is_empty() {
                    resolved.push(self.inner.root_dir.clone());
                }
                resolved
            }
        };

        let job_id = self.inner.indexer.start_job(roots).await?;
        self.inner.settings.write().await.active_index_job = Some(job_id);
        self.indexing_get_status().await
    }

    /// Pauses the active indexing job.
    pub async fn indexing_pause(&self) -> ApiResult<IndexingProgressDto> {
        if let Some(job_id) = self.inner.settings.read().await.active_index_job {
            self.inner.indexer.pause_job(job_id).await?;
        }
        self.indexing_get_status().await
    }

    /// Resumes a paused indexing job.
    pub async fn indexing_resume(&self) -> ApiResult<IndexingProgressDto> {
        if let Some(job_id) = self.inner.settings.read().await.active_index_job {
            self.inner.indexer.resume_job(job_id).await?;
        }
        self.indexing_get_status().await
    }

    /// Cancels an active or paused indexing job.
    pub async fn indexing_cancel(&self) -> ApiResult<IndexingProgressDto> {
        if let Some(job_id) = self.inner.settings.read().await.active_index_job {
            self.inner.indexer.cancel_job(job_id).await?;
        }
        self.indexing_get_status().await
    }

    /// Runs periodic index state verification to reconcile missed filesystem events.
    pub async fn indexing_verify(&self) -> ApiResult<IndexingVerifyResponse> {
        let before_active = self.inner.storage.list_files(false).await?.len() as u64;
        let changed = self.inner.indexer.verify_index_state().await?;
        let after_active = self.inner.storage.list_files(false).await?.len() as u64;
        let missing_removed = before_active.saturating_sub(after_active);
        let stale_reindexed = changed.saturating_sub(missing_removed);
        Ok(IndexingVerifyResponse {
            checked_files: before_active.max(after_active),
            missing_removed,
            stale_reindexed,
        })
    }
}

use std::path::Path;

fn graph_edge_to_dto(edge: GraphEdge) -> GraphEdgeDto {
    let (provenance, rule) = match edge.origin {
        EdgeOrigin::Manual => ("manual".to_owned(), None),
        EdgeOrigin::Auto { rule, .. } => (
            "auto".to_owned(),
            Some(auto_link_rule_to_slug(rule).to_owned()),
        ),
    };
    GraphEdgeDto {
        id: edge.id.to_string(),
        source_id: edge.source.to_string(),
        target_id: edge.target.to_string(),
        kind: edge_kind_to_slug(edge.kind).to_owned(),
        provenance,
        rule,
        weight: 1.0,
    }
}

fn parse_search_sort(raw: Option<&str>) -> ApiResult<SearchSort> {
    match raw.unwrap_or("relevance").trim() {
        "relevance" => Ok(SearchSort::Relevance),
        "modified_desc" => Ok(SearchSort::ModifiedDesc),
        "modified_asc" => Ok(SearchSort::ModifiedAsc),
        "size_desc" => Ok(SearchSort::SizeDesc),
        "size_asc" => Ok(SearchSort::SizeAsc),
        "name_asc" | "title_asc" => Ok(SearchSort::TitleAsc),
        other => Err(ApiError::validation(format!(
            "unknown search sort_by '{other}'"
        ))),
    }
}

fn index_status_to_slug(status: IndexJobStatus) -> &'static str {
    match status {
        IndexJobStatus::Pending => "idle",
        IndexJobStatus::Running => "running",
        IndexJobStatus::Paused => "paused",
        IndexJobStatus::Completed => "completed",
        IndexJobStatus::Cancelled => "cancelled",
        IndexJobStatus::Failed => "failed",
    }
}
