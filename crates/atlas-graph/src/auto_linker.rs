//! Deterministic local automatic linking engine covering all 7 spec.md Section 10.4 rules
//! while strictly preserving every user-created manual link (spec.md 10.5) with zero AI/cloud deps.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};

use atlas_core::{AtlasError, AtlasResult, EdgeId, FileId, NodeId};
use atlas_storage::{ContentStore, FileRecord, GraphStore, MetadataStore};

use crate::store::SqliteGraphService;
use crate::{
    AutoLinkEngine, AutoLinkRule, EdgeKind, EdgeManager, EdgeOrigin, GraphEdge, GraphNode,
    NodeKind, NodeManager,
};

/// User-configured pattern rule producing automatic graph links (spec.md 10.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserLinkRule {
    /// Non-empty rule identifier recorded in edge provenance.
    pub name: String,
    /// Case-insensitive substring matched against source node title.
    pub source_title_contains: String,
    /// Case-insensitive substring matched against target node title.
    pub target_title_contains: String,
    /// Edge relation type created when both titles match.
    pub edge_kind: EdgeKind,
}

/// Configuration selecting active automatic linking rules and thresholds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoLinkConfig {
    /// Link files/subfolders to their parent folder nodes.
    pub enable_folder_hierarchy: bool,
    /// Link nodes sharing one or more common tags.
    pub enable_common_tag: bool,
    /// Parse markdown links `[label](target)` from extracted text.
    pub enable_document_reference: bool,
    /// Link file nodes sharing an identical SHA-256 content hash.
    pub enable_identical_file_hash: bool,
    /// Parse explicit wiki links `[[Target]]` from extracted text.
    pub enable_explicit_link: bool,
    /// Optional deterministic Jaccard token similarity over extracted text (no AI).
    pub enable_text_similarity: bool,
    /// Minimum Jaccard similarity in `(0.0, 1.0]` required to emit a `TextSimilarity` edge.
    pub text_similarity_threshold: f64,
    /// Custom user-defined title matching rules.
    pub user_rules: Vec<UserLinkRule>,
}

impl Default for AutoLinkConfig {
    fn default() -> Self {
        Self {
            enable_folder_hierarchy: true,
            enable_common_tag: true,
            enable_document_reference: true,
            enable_identical_file_hash: true,
            enable_explicit_link: true,
            enable_text_similarity: false,
            text_similarity_threshold: 0.35,
            user_rules: Vec::new(),
        }
    }
}

impl AutoLinkConfig {
    /// Validates threshold bounds and user rules.
    pub fn validate(&self) -> AtlasResult<()> {
        if !self.text_similarity_threshold.is_finite()
            || self.text_similarity_threshold <= 0.0
            || self.text_similarity_threshold > 1.0
        {
            return Err(AtlasError::Validation(
                "text_similarity_threshold must be finite and in (0.0, 1.0]".to_owned(),
            ));
        }
        for rule in &self.user_rules {
            if rule.name.trim().is_empty()
                || rule.source_title_contains.trim().is_empty()
                || rule.target_title_contains.trim().is_empty()
            {
                return Err(AtlasError::Validation(
                    "UserLinkRule name and match patterns must not be empty".to_owned(),
                ));
            }
        }
        Ok(())
    }
}

/// Deterministic local automatic linking engine implementing [`AutoLinkEngine`].
#[derive(Debug, Clone)]
pub struct LocalAutoLinkEngine {
    graph: SqliteGraphService,
    config: AutoLinkConfig,
}

impl LocalAutoLinkEngine {
    /// Creates a new auto-link engine after validating `config`.
    pub fn new(graph: SqliteGraphService, config: AutoLinkConfig) -> AtlasResult<Self> {
        config.validate()?;
        Ok(Self { graph, config })
    }

    /// Returns the active [`AutoLinkConfig`].
    #[must_use]
    pub fn config(&self) -> &AutoLinkConfig {
        &self.config
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CandidateKey {
    source: NodeId,
    target: NodeId,
    kind: EdgeKind,
    rule: AutoLinkRule,
}

struct CandidateEdge {
    source: NodeId,
    target: NodeId,
    kind: EdgeKind,
    rule: AutoLinkRule,
    provenance_source: String,
}

#[async_trait]
impl AutoLinkEngine for LocalAutoLinkEngine {
    async fn recompute_auto_links(&self) -> AtlasResult<u64> {
        let _sync_guard = self.graph.sync_lock().lock().await;
        let storage = self.graph.storage();
        let mut nodes = self.graph.list_all_nodes().await?;
        let files = storage.list_files(false).await?;
        let files_by_id: HashMap<FileId, FileRecord> =
            files.into_iter().map(|f| (f.id, f)).collect();

        // Build lookup maps for resolving document/explicit references.
        let mut node_by_title_lower: HashMap<String, NodeId> = HashMap::new();
        let mut node_by_stem_lower: HashMap<String, NodeId> = HashMap::new();
        let mut folder_by_title: HashMap<String, NodeId> = HashMap::new();

        for node in &nodes {
            let lower = node.title.trim().to_lowercase();
            node_by_title_lower.entry(lower).or_insert(node.id);
            if let Some(stem) = Path::new(&node.title)
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_lowercase)
            {
                node_by_stem_lower.entry(stem).or_insert(node.id);
            }
            if node.kind == NodeKind::Folder {
                folder_by_title.insert(node.title.clone(), node.id);
            }
        }

        // Load extracted texts for all file-backed nodes once.
        let mut extracted_by_node: HashMap<NodeId, String> = HashMap::new();
        for node in &nodes {
            if let Some(fid) = node.file_id {
                if let Some(text) = storage.get_extracted_text(fid).await? {
                    if !text.trim().is_empty() {
                        extracted_by_node.insert(node.id, text);
                    }
                }
            }
        }

        let mut candidates: Vec<CandidateEdge> = Vec::new();
        let mut rules_to_refresh: Vec<AutoLinkRule> = Vec::new();

        // 1. FolderHierarchy
        if self.config.enable_folder_hierarchy {
            rules_to_refresh.push(AutoLinkRule::FolderHierarchy);
            let now = Utc::now();
            let existing_nodes_snapshot = nodes.clone();

            for node in &existing_nodes_snapshot {
                let Some(fid) = node.file_id else { continue };
                let Some(file) = files_by_id.get(&fid) else {
                    continue;
                };
                let Some(parent) = file.path.parent() else {
                    continue;
                };
                let parent_str = parent.to_string_lossy().into_owned();
                if parent_str.trim().is_empty() {
                    continue;
                }

                let folder_id = if let Some(&id) = folder_by_title.get(&parent_str) {
                    id
                } else {
                    let folder = GraphNode {
                        id: NodeId::new(),
                        kind: NodeKind::Folder,
                        title: parent_str.clone(),
                        file_id: None,
                        created_at: now,
                    };
                    let id = folder.id;
                    self.graph.upsert_node(&folder).await?;
                    folder_by_title.insert(parent_str, id);
                    nodes.push(folder);
                    id
                };

                if folder_id != node.id {
                    candidates.push(CandidateEdge {
                        source: folder_id,
                        target: node.id,
                        kind: EdgeKind::Contains,
                        rule: AutoLinkRule::FolderHierarchy,
                        provenance_source: "auto.folder_hierarchy".to_owned(),
                    });
                }
            }
        }

        // 2. CommonTag
        if self.config.enable_common_tag {
            rules_to_refresh.push(AutoLinkRule::CommonTag);
            let tags = storage.list_tags().await?;
            for tag in tags {
                let mut tagged_nodes = storage.nodes_for_tag(tag.id).await?;
                tagged_nodes.sort();
                tagged_nodes.dedup();
                for i in 0..tagged_nodes.len() {
                    for j in (i + 1)..tagged_nodes.len() {
                        candidates.push(CandidateEdge {
                            source: tagged_nodes[i],
                            target: tagged_nodes[j],
                            kind: EdgeKind::Related,
                            rule: AutoLinkRule::CommonTag,
                            provenance_source: format!("auto.common_tag:{}", tag.name),
                        });
                    }
                }
            }
        }

        // 3. DocumentReference (`[label](target)`)
        if self.config.enable_document_reference {
            rules_to_refresh.push(AutoLinkRule::DocumentReference);
            for (&src_id, text) in &extracted_by_node {
                for target_ref in extract_markdown_link_targets(text) {
                    if let Some(dst_id) = resolve_node_reference(
                        &target_ref,
                        &node_by_title_lower,
                        &node_by_stem_lower,
                    ) {
                        if dst_id != src_id {
                            candidates.push(CandidateEdge {
                                source: src_id,
                                target: dst_id,
                                kind: EdgeKind::References,
                                rule: AutoLinkRule::DocumentReference,
                                provenance_source: "auto.document_reference".to_owned(),
                            });
                        }
                    }
                }
            }
        }

        // 4. ExplicitLink (`[[Target]]` / `[[Target|Alias]]`)
        if self.config.enable_explicit_link {
            rules_to_refresh.push(AutoLinkRule::ExplicitLink);
            for (&src_id, text) in &extracted_by_node {
                for wiki_target in extract_wiki_links(text) {
                    if let Some(dst_id) = resolve_node_reference(
                        &wiki_target,
                        &node_by_title_lower,
                        &node_by_stem_lower,
                    ) {
                        if dst_id != src_id {
                            candidates.push(CandidateEdge {
                                source: src_id,
                                target: dst_id,
                                kind: EdgeKind::References,
                                rule: AutoLinkRule::ExplicitLink,
                                provenance_source: "auto.explicit_link".to_owned(),
                            });
                        }
                    }
                }
            }
        }

        // 5. IdenticalFileHash
        if self.config.enable_identical_file_hash {
            rules_to_refresh.push(AutoLinkRule::IdenticalFileHash);
            let mut by_hash: BTreeMap<String, Vec<NodeId>> = BTreeMap::new();
            for node in &nodes {
                let Some(fid) = node.file_id else { continue };
                let Some(file) = files_by_id.get(&fid) else {
                    continue;
                };
                if let Some(hash) = file
                    .content_hash
                    .as_deref()
                    .filter(|h| !h.trim().is_empty())
                {
                    by_hash.entry(hash.to_owned()).or_default().push(node.id);
                }
            }
            for (_hash, mut group) in by_hash {
                group.sort();
                group.dedup();
                for i in 0..group.len() {
                    for j in (i + 1)..group.len() {
                        candidates.push(CandidateEdge {
                            source: group[i],
                            target: group[j],
                            kind: EdgeKind::Related,
                            rule: AutoLinkRule::IdenticalFileHash,
                            provenance_source: "auto.identical_file_hash".to_owned(),
                        });
                    }
                }
            }
        }

        // 6. UserRule
        if !self.config.user_rules.is_empty() {
            rules_to_refresh.push(AutoLinkRule::UserRule);
            for rule in &self.config.user_rules {
                let src_pat = rule.source_title_contains.to_lowercase();
                let dst_pat = rule.target_title_contains.to_lowercase();
                let matching_sources: Vec<NodeId> = nodes
                    .iter()
                    .filter(|n| n.title.to_lowercase().contains(&src_pat))
                    .map(|n| n.id)
                    .collect();
                let matching_targets: Vec<NodeId> = nodes
                    .iter()
                    .filter(|n| n.title.to_lowercase().contains(&dst_pat))
                    .map(|n| n.id)
                    .collect();
                for &s in &matching_sources {
                    for &t in &matching_targets {
                        if s != t {
                            candidates.push(CandidateEdge {
                                source: s,
                                target: t,
                                kind: rule.edge_kind,
                                rule: AutoLinkRule::UserRule,
                                provenance_source: format!("auto.user_rule:{}", rule.name),
                            });
                        }
                    }
                }
            }
        }

        // 7. Optional TextSimilarity (deterministic local Jaccard token overlap — zero AI)
        if self.config.enable_text_similarity {
            rules_to_refresh.push(AutoLinkRule::TextSimilarity);
            let mut token_sets: Vec<(NodeId, HashSet<String>)> = extracted_by_node
                .iter()
                .map(|(&nid, text)| (nid, tokenize_for_similarity(text)))
                .filter(|(_, set)| !set.is_empty())
                .collect();
            token_sets.sort_by_key(|(nid, _)| *nid);

            for i in 0..token_sets.len() {
                for j in (i + 1)..token_sets.len() {
                    let sim = jaccard_similarity(&token_sets[i].1, &token_sets[j].1);
                    if sim >= self.config.text_similarity_threshold {
                        candidates.push(CandidateEdge {
                            source: token_sets[i].0,
                            target: token_sets[j].0,
                            kind: EdgeKind::Related,
                            rule: AutoLinkRule::TextSimilarity,
                            provenance_source: "auto.text_similarity".to_owned(),
                        });
                    }
                }
            }
        }

        // Clear ONLY previous automatic edges for the recomputed rules; manual edges stay untouched!
        for rule in rules_to_refresh {
            self.graph.clear_auto_edges(rule).await?;
        }

        // Deduplicate candidates and persist.
        let mut inserted_keys: HashSet<CandidateKey> = HashSet::new();
        let mut created_count: u64 = 0;
        let now = Utc::now();

        for cand in candidates {
            if cand.source == cand.target {
                continue;
            }
            let key = CandidateKey {
                source: cand.source,
                target: cand.target,
                kind: cand.kind,
                rule: cand.rule,
            };
            if !inserted_keys.insert(key) {
                continue;
            }
            let edge = GraphEdge {
                id: EdgeId::new(),
                source: cand.source,
                target: cand.target,
                kind: cand.kind,
                origin: EdgeOrigin::Auto {
                    rule: cand.rule,
                    source: cand.provenance_source,
                },
                created_at: now,
            };
            self.graph.create_edge(&edge).await?;
            created_count += 1;
        }

        tracing::info!(
            auto_edges_created = created_count,
            "recomputed automatic graph links"
        );
        Ok(created_count)
    }
}

/// Extracts local markdown link targets from `[label](target)` syntax (ignoring external URLs).
#[must_use]
pub fn extract_markdown_link_targets(text: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b']' && i + 1 < bytes.len() && bytes[i + 1] == b'(' {
            let start = i + 2;
            if let Some(rel_end) = text[start..].find(')') {
                let raw_target = text[start..start + rel_end].trim();
                let lower = raw_target.to_ascii_lowercase();
                if !raw_target.is_empty()
                    && !lower.starts_with("http://")
                    && !lower.starts_with("https://")
                    && !lower.starts_with("mailto:")
                    && !raw_target.starts_with('#')
                {
                    let clean = raw_target.split('#').next().unwrap_or(raw_target).trim();
                    if !clean.is_empty() {
                        targets.push(clean.to_owned());
                    }
                }
                i = start + rel_end + 1;
                continue;
            }
        }
        i += 1;
    }
    targets
}

/// Extracts explicit wiki-style links from `[[Target]]` or `[[Target|Alias]]`.
#[must_use]
pub fn extract_wiki_links(text: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find("[[") {
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("]]") else {
            break;
        };
        let inside = &after_open[..close];
        let target = inside.split('|').next().unwrap_or(inside).trim();
        if !target.is_empty() {
            links.push(target.to_owned());
        }
        rest = &after_open[close + 2..];
    }
    links
}

fn resolve_node_reference(
    raw_ref: &str,
    by_title: &HashMap<String, NodeId>,
    by_stem: &HashMap<String, NodeId>,
) -> Option<NodeId> {
    let trimmed = raw_ref.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower_full = trimmed.to_lowercase();
    if let Some(&id) = by_title.get(&lower_full) {
        return Some(id);
    }
    let path = Path::new(trimmed);
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let lower_name = name.to_lowercase();
        if let Some(&id) = by_title.get(&lower_name) {
            return Some(id);
        }
    }
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        let lower_stem = stem.to_lowercase();
        if let Some(&id) = by_stem.get(&lower_stem) {
            return Some(id);
        }
    }
    None
}

fn tokenize_for_similarity(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|tok| tok.chars().count() >= 2)
        .collect()
}

/// Deterministic Jaccard similarity coefficient `|a ∩ b| / |a ∪ b|` in `[0.0, 1.0]`.
#[must_use]
pub fn jaccard_similarity(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 0.0;
    }
    let intersection = a.intersection(b).count() as f64;
    let union = a.union(b).count() as f64;
    if union == 0.0 {
        0.0
    } else {
        intersection / union
    }
}
