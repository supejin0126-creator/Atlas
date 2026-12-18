//! Atlas Search — unified full-text, metadata, and vocabulary search contracts (spec.md Section 9).

use std::path::PathBuf;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use atlas_core::{
    AtlasError, AtlasResult, CollectionId, Module, ModuleContext, ModuleDescriptor, ModuleHealth,
    ModuleId, TagId,
};

pub mod engine;
pub mod query_parser;
pub mod schema;

pub use engine::TantivySearchEngine;
pub use query_parser::{build_preview_snippet, parse_user_query, ParsedSearchInput};
pub use schema::{
    slug_to_target, target_to_slug, AtlasSearchSchema, TOKENIZER_NGRAM, TOKENIZER_WORD,
};

/// Searchable domain targets defined in spec.md Section 9.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchTarget {
    /// Local file name.
    FileName,
    /// Local file path.
    FilePath,
    /// File extension.
    Extension,
    /// File byte size metadata.
    FileSize,
    /// Last modified date metadata.
    ModifiedDate,
    /// Extracted document text.
    DocumentText,
    /// Personal note content.
    Note,
    /// Knowledge graph node.
    GraphNode,
    /// Tag name.
    Tag,
    /// Collection name/description.
    Collection,
    /// English vocabulary word and Korean meaning (spec.md 9.3).
    Vocabulary,
}

/// Result sort ordering for unified search queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchSort {
    /// Highest BM25 / lexical relevance score first.
    Relevance,
    /// Most recently modified first.
    ModifiedDesc,
    /// Oldest modified first.
    ModifiedAsc,
    /// Largest file size first.
    SizeDesc,
    /// Smallest file size first.
    SizeAsc,
    /// Alphabetical title ascending.
    TitleAsc,
}

/// Compound metadata filters combined with full-text queries (spec.md 9.3).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchFilter {
    /// Restrict search to specific target kinds (empty means all targets).
    pub targets: Vec<SearchTarget>,
    /// Allowed lowercase file extensions.
    pub extensions: Vec<String>,
    /// Minimum file size in bytes.
    pub min_size_bytes: Option<u64>,
    /// Maximum file size in bytes.
    pub max_size_bytes: Option<u64>,
    /// Only include items modified at or after this timestamp.
    pub modified_after: Option<DateTime<Utc>>,
    /// Only include items modified at or before this timestamp.
    pub modified_before: Option<DateTime<Utc>>,
    /// Required tags.
    pub tag_ids: Vec<TagId>,
    /// Required collections.
    pub collection_ids: Vec<CollectionId>,
}

/// Unified search query payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchQuery {
    /// User query text (may be empty if searching purely by metadata filter).
    pub text: String,
    /// Compound filter criteria.
    pub filter: SearchFilter,
    /// Result ordering.
    pub sort: SearchSort,
    /// Maximum hits to return (`1..=1000`).
    pub limit: usize,
    /// Pagination offset.
    pub offset: usize,
}

impl SearchQuery {
    /// Validates query bounds and filter consistency.
    pub fn validate(&self) -> AtlasResult<()> {
        if self.limit == 0 || self.limit > 1000 {
            return Err(AtlasError::Validation(
                "search query limit must be between 1 and 1000".to_owned(),
            ));
        }
        if let (Some(min), Some(max)) = (self.filter.min_size_bytes, self.filter.max_size_bytes) {
            if min > max {
                return Err(AtlasError::Validation(
                    "min_size_bytes cannot exceed max_size_bytes".to_owned(),
                ));
            }
        }
        if let (Some(after), Some(before)) =
            (self.filter.modified_after, self.filter.modified_before)
        {
            if after > before {
                return Err(AtlasError::Validation(
                    "modified_after cannot be later than modified_before".to_owned(),
                ));
            }
        }
        Ok(())
    }
}

/// Single document submitted to the local search index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchDocument {
    /// Unique string document ID across indexed entities.
    pub doc_id: String,
    /// Primary target classification.
    pub target: SearchTarget,
    /// Display title (file name, node title, or vocabulary word).
    pub title: String,
    /// Optional body text (extracted document content, note body, or vocabulary meaning).
    pub body: Option<String>,
    /// Optional local path.
    pub path: Option<PathBuf>,
    /// Optional lowercase extension.
    pub extension: Option<String>,
    /// Optional size in bytes.
    pub size_bytes: Option<u64>,
    /// Optional modification timestamp.
    pub modified_at: Option<DateTime<Utc>>,
    /// Associated tag identifiers for compound tag filtering.
    #[serde(default)]
    pub tag_ids: Vec<TagId>,
    /// Associated collection identifiers for compound collection filtering.
    #[serde(default)]
    pub collection_ids: Vec<CollectionId>,
}

/// Single search result with preview snippet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    /// Matching document identifier.
    pub doc_id: String,
    /// Matched target kind.
    pub target: SearchTarget,
    /// Display title.
    pub title: String,
    /// Optional highlighted preview snippet.
    pub preview: Option<String>,
    /// Relevance score.
    pub score: f32,
}

/// Paginated response returned by [`SearchEngine::search`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResponse {
    /// Total estimated matches.
    pub total_hits: u64,
    /// Returned page of hits.
    pub hits: Vec<SearchHit>,
    /// Execution duration in milliseconds.
    pub elapsed_ms: u64,
}

/// Unified local search engine contract (Tantivy-backed in Phase 4, zero AI/cloud dependency).
#[async_trait]
pub trait SearchEngine: Send + Sync {
    /// Executes a unified query asynchronously.
    async fn search(&self, query: &SearchQuery) -> AtlasResult<SearchResponse>;

    /// Upserts a document into the local search index.
    async fn index_document(&self, document: &SearchDocument) -> AtlasResult<()>;

    /// Removes a document from the local search index.
    async fn remove_document(&self, doc_id: &str) -> AtlasResult<()>;

    /// Rebuilds the entire search index from Atlas Storage (spec.md 6.3 & 9.3).
    async fn rebuild_index(&self) -> AtlasResult<u64>;
}

/// Atlas Search module implementation registered with [`atlas_core::ModuleRegistry`].
#[derive(Debug, Default)]
pub struct SearchModule {
    index_dir: Option<PathBuf>,
    running: bool,
}

impl SearchModule {
    /// Creates a new uninitialized [`SearchModule`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            index_dir: None,
            running: false,
        }
    }

    /// Returns the configured local search index directory once initialized.
    #[must_use]
    pub fn index_dir(&self) -> Option<&PathBuf> {
        self.index_dir.as_ref()
    }
}

#[async_trait]
impl Module for SearchModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: ModuleId::Search,
            name: "Atlas Search",
            version: env!("CARGO_PKG_VERSION"),
            description: "Unified local full-text, metadata, and vocabulary search engine",
        }
    }

    async fn init(&mut self, ctx: ModuleContext) -> AtlasResult<()> {
        self.index_dir = Some(ctx.config().search_index_dir.clone());
        self.running = true;
        tracing::info!("atlas-search module initialized");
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
    fn search_query_validation_catches_invalid_bounds() {
        let valid = SearchQuery {
            text: "rust".to_owned(),
            filter: SearchFilter {
                targets: vec![SearchTarget::DocumentText, SearchTarget::Vocabulary],
                min_size_bytes: Some(10),
                max_size_bytes: Some(100),
                ..SearchFilter::default()
            },
            sort: SearchSort::Relevance,
            limit: 50,
            offset: 0,
        };
        assert!(valid.validate().is_ok());

        let zero_limit = SearchQuery {
            limit: 0,
            ..valid.clone()
        };
        assert!(zero_limit.validate().is_err());

        let inverted_sizes = SearchQuery {
            filter: SearchFilter {
                min_size_bytes: Some(500),
                max_size_bytes: Some(100),
                ..SearchFilter::default()
            },
            ..valid
        };
        assert!(inverted_sizes.validate().is_err());
    }

    #[tokio::test]
    async fn search_module_lifecycle() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(AppConfig::for_data_dir(dir.path())).expect("state");
        state
            .register_module(Box::new(SearchModule::new()))
            .await
            .expect("register");
        let results = state.start().await.expect("start");
        assert!(results[0].1.is_ok());
        assert_eq!(
            state.module_status(&ModuleId::Search).await,
            Some(ModuleHealth::Running)
        );
        state.shutdown(Duration::from_secs(1)).await.expect("stop");
        assert_eq!(
            state.module_status(&ModuleId::Search).await,
            Some(ModuleHealth::Stopped)
        );
    }

    #[tokio::test]
    async fn open_or_create_recovers_cleanly_from_corrupt_meta_json() {
        let dir = tempfile::tempdir().expect("tempdir");
        let index_dir = dir.path().join("corrupt_index");
        std::fs::create_dir_all(&index_dir).expect("mkdir");
        std::fs::write(index_dir.join("meta.json"), b"{not valid tantivy json")
            .expect("write corrupt meta.json");

        let engine = TantivySearchEngine::open_or_create(&index_dir, None)
            .expect("must clear and recover from corrupt index");

        let doc = SearchDocument {
            doc_id: "recovered-1".to_owned(),
            target: SearchTarget::Note,
            title: "Recovered Note".to_owned(),
            body: Some("Local-first search recovery works".to_owned()),
            path: None,
            extension: None,
            size_bytes: None,
            modified_at: None,
            tag_ids: Vec::new(),
            collection_ids: Vec::new(),
        };
        engine
            .index_document(&doc)
            .await
            .expect("index after recovery");

        let resp = engine
            .search(&SearchQuery {
                text: "recovery".to_owned(),
                filter: SearchFilter::default(),
                sort: SearchSort::Relevance,
                limit: 10,
                offset: 0,
            })
            .await
            .expect("search after recovery");
        assert_eq!(resp.total_hits, 1);
        assert_eq!(resp.hits[0].doc_id, "recovered-1");
    }
}
