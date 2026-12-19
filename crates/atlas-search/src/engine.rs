//! Tantivy-backed unified local search engine implementing [`SearchEngine`] and
//! [`atlas_indexer::SearchIndexSink`] (spec.md Section 9 & 18.2).

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::ops::Bound;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use tantivy::collector::TopDocs;
use tantivy::directory::MmapDirectory;
use tantivy::query::{AllQuery, BooleanQuery, BoostQuery, Occur, Query, RangeQuery, TermQuery};
use tantivy::schema::{IndexRecordOption, Value};
use tantivy::{doc, Index, IndexReader, IndexWriter, ReloadPolicy, TantivyDocument, Term};

use atlas_core::{AtlasError, AtlasResult, CollectionId, FileId, TagId};
use atlas_indexer::SearchIndexSink;
use atlas_storage::{
    ContentStore, FileRecord, GraphStore, MetadataStore, SqliteStorage, VocabularyStore,
};

use crate::query_parser::{build_preview_snippet, parse_user_query, ParsedSearchInput};
use crate::schema::{slug_to_target, target_to_slug, AtlasSearchSchema};
use crate::{
    SearchDocument, SearchEngine, SearchHit, SearchQuery, SearchResponse, SearchSort, SearchTarget,
};

/// Default Tantivy writer heap budget (15 MiB — conservative for desktop and Android).
const WRITER_HEAP_BYTES: usize = 15 * 1024 * 1024;

/// Maximum candidate hits collected per query before sorting/pagination.
const MAX_COLLECTED_CANDIDATES: usize = 10_000;

/// Maximum characters included in each [`SearchHit::preview`] snippet.
const PREVIEW_MAX_CHARS: usize = 160;

/// Maximum characters per query term expanded into n-gram `TermQuery` clauses.
const MAX_NGRAM_QUERY_CHARS: usize = 128;

/// Unified local search engine powered by Tantivy (zero cloud or AI dependencies).
#[derive(Clone)]
pub struct TantivySearchEngine {
    reader: IndexReader,
    writer: Arc<Mutex<IndexWriter>>,
    schema: AtlasSearchSchema,
    storage: Option<SqliteStorage>,
}

impl fmt::Debug for TantivySearchEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TantivySearchEngine")
            .field("has_storage", &self.storage.is_some())
            .finish()
    }
}

impl TantivySearchEngine {
    /// Opens an existing Tantivy index in `index_dir` or creates a new one if absent.
    pub fn open_or_create(index_dir: &Path, storage: Option<SqliteStorage>) -> AtlasResult<Self> {
        if index_dir.as_os_str().is_empty() {
            return Err(AtlasError::Config(
                "search index directory path must not be empty".to_owned(),
            ));
        }
        if index_dir.to_string_lossy().contains('\0') {
            return Err(AtlasError::PathViolation(
                "search index directory path must not contain NUL bytes".to_owned(),
            ));
        }

        std::fs::create_dir_all(index_dir)
            .map_err(|e| AtlasError::io("creating search index directory", e))?;

        let atlas_schema = AtlasSearchSchema::build();
        let mmap_dir = MmapDirectory::open(index_dir).map_err(|e| {
            AtlasError::Storage(format!("failed to open Tantivy MmapDirectory: {e}"))
        })?;

        let index = if Index::exists(&mmap_dir)
            .map_err(|e| AtlasError::Storage(format!("failed to inspect Tantivy directory: {e}")))?
        {
            match Index::open(mmap_dir) {
                Ok(existing) if existing.schema() == atlas_schema.schema => existing,
                Ok(_) | Err(_) => {
                    tracing::warn!(
                        "existing Tantivy index schema mismatch or corruption; clearing and recreating clean index"
                    );
                    clear_directory_contents(index_dir)?;
                    let fresh_dir = MmapDirectory::open(index_dir).map_err(|e| {
                        AtlasError::Storage(format!("failed to reopen Tantivy directory: {e}"))
                    })?;
                    Index::create(fresh_dir, atlas_schema.schema.clone(), Default::default())
                        .map_err(|e| {
                            AtlasError::Storage(format!("failed to recreate Tantivy index: {e}"))
                        })?
                }
            }
        } else {
            Index::create(mmap_dir, atlas_schema.schema.clone(), Default::default())
                .map_err(|e| AtlasError::Storage(format!("failed to create Tantivy index: {e}")))?
        };

        Self::from_index(index, atlas_schema, storage)
    }

    /// Creates an ephemeral in-memory Tantivy search engine (ideal for isolated tests).
    pub fn in_memory(storage: Option<SqliteStorage>) -> AtlasResult<Self> {
        let atlas_schema = AtlasSearchSchema::build();
        let index = Index::create_in_ram(atlas_schema.schema.clone());
        Self::from_index(index, atlas_schema, storage)
    }

    fn from_index(
        index: Index,
        schema: AtlasSearchSchema,
        storage: Option<SqliteStorage>,
    ) -> AtlasResult<Self> {
        AtlasSearchSchema::register_tokenizers(&index);
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()
            .map_err(|e| AtlasError::Storage(format!("failed to build Tantivy reader: {e}")))?;
        let writer = index
            .writer(WRITER_HEAP_BYTES)
            .map_err(|e| AtlasError::Storage(format!("failed to build Tantivy writer: {e}")))?;

        Ok(Self {
            reader,
            writer: Arc::new(Mutex::new(writer)),
            schema,
            storage,
        })
    }

    /// Indexes a batch of documents in a single Tantivy commit for high throughput.
    pub async fn index_documents_batch(&self, documents: Vec<SearchDocument>) -> AtlasResult<u64> {
        for doc in &documents {
            validate_document(doc)?;
        }
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut writer = this
                .writer
                .lock()
                .map_err(|_| AtlasError::Internal("Tantivy writer mutex poisoned".to_owned()))?;
            let count = documents.len() as u64;
            let write_res: AtlasResult<()> = (|| {
                for document in &documents {
                    writer.delete_term(Term::from_field_text(this.schema.doc_id, &document.doc_id));
                    let tantivy_doc = to_tantivy_document(&this.schema, document);
                    writer.add_document(tantivy_doc).map_err(|e| {
                        AtlasError::Storage(format!("failed to add Tantivy document: {e}"))
                    })?;
                }
                writer.commit().map_err(|e| {
                    AtlasError::Storage(format!("failed to commit Tantivy batch: {e}"))
                })?;
                Ok(())
            })();
            if let Err(err) = write_res {
                let _ = writer.rollback();
                return Err(err);
            }
            this.reader.reload().map_err(|e| {
                AtlasError::Storage(format!("failed to reload Tantivy reader: {e}"))
            })?;
            Ok(count)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("index_documents_batch task failed: {e}")))?
    }

    fn search_sync(&self, query: &SearchQuery) -> AtlasResult<SearchResponse> {
        let start = Instant::now();
        let parsed = parse_user_query(&query.text);
        let tantivy_query = build_tantivy_query(&self.schema, query, &parsed);

        let searcher = self.reader.searcher();
        let top_docs = searcher
            .search(
                &tantivy_query,
                &TopDocs::with_limit(MAX_COLLECTED_CANDIDATES),
            )
            .map_err(|e| AtlasError::Storage(format!("Tantivy search execution failed: {e}")))?;

        let snippet_terms: Vec<String> = parsed
            .terms
            .iter()
            .chain(parsed.phrases.iter())
            .cloned()
            .collect();

        let mut candidates: Vec<ScoredCandidate> = Vec::with_capacity(top_docs.len());
        for (score, addr) in top_docs {
            let retrieved: TantivyDocument = searcher.doc(addr).map_err(|e| {
                AtlasError::Storage(format!("failed to fetch Tantivy document: {e}"))
            })?;

            let doc_id = first_str(&retrieved, self.schema.doc_id).unwrap_or_default();
            let target_slug = first_str(&retrieved, self.schema.target).unwrap_or_default();
            let target = slug_to_target(&target_slug).unwrap_or(SearchTarget::FileName);
            let title = first_str(&retrieved, self.schema.title).unwrap_or_default();
            let body = first_str(&retrieved, self.schema.body);
            let path = first_str(&retrieved, self.schema.path);
            let has_size = first_u64(&retrieved, self.schema.has_size).unwrap_or(0) == 1;
            let size_bytes = has_size
                .then(|| first_u64(&retrieved, self.schema.size_bytes))
                .flatten();
            let has_modified = first_u64(&retrieved, self.schema.has_modified).unwrap_or(0) == 1;
            let modified_at_secs = has_modified
                .then(|| first_i64(&retrieved, self.schema.modified_at_secs))
                .flatten();

            // Exact phrase verification across title, body, and path (case-insensitive).
            if !parsed.phrases.is_empty()
                && !matches_all_phrases(&parsed.phrases, &title, body.as_deref(), path.as_deref())
            {
                continue;
            }

            candidates.push(ScoredCandidate {
                doc_id,
                target,
                title,
                body,
                path,
                score,
                size_bytes,
                modified_at_secs,
            });
        }

        sort_candidates(&mut candidates, query.sort);

        let total_hits = candidates.len() as u64;
        // Defer preview snippet allocation until after sorting and pagination (spec.md 18.2).
        let hits: Vec<SearchHit> = candidates
            .into_iter()
            .skip(query.offset)
            .take(query.limit)
            .map(|c| {
                let preview_source = c
                    .body
                    .as_deref()
                    .filter(|b| !b.trim().is_empty())
                    .or(c.path.as_deref())
                    .unwrap_or(&c.title);
                let preview =
                    build_preview_snippet(preview_source, &snippet_terms, PREVIEW_MAX_CHARS);
                SearchHit {
                    doc_id: c.doc_id,
                    target: c.target,
                    title: c.title,
                    preview,
                    score: c.score,
                }
            })
            .collect();

        Ok(SearchResponse {
            total_hits,
            hits,
            elapsed_ms: start.elapsed().as_millis() as u64,
        })
    }
}

struct ScoredCandidate {
    doc_id: String,
    target: SearchTarget,
    title: String,
    body: Option<String>,
    path: Option<String>,
    score: f32,
    size_bytes: Option<u64>,
    modified_at_secs: Option<i64>,
}

#[async_trait]
impl SearchEngine for TantivySearchEngine {
    async fn search(&self, query: &SearchQuery) -> AtlasResult<SearchResponse> {
        query.validate()?;
        let this = self.clone();
        let query = query.clone();
        tokio::task::spawn_blocking(move || this.search_sync(&query))
            .await
            .map_err(|e| AtlasError::Internal(format!("search task failed: {e}")))?
    }

    async fn index_document(&self, document: &SearchDocument) -> AtlasResult<()> {
        validate_document(document)?;
        let this = self.clone();
        let document = document.clone();
        tokio::task::spawn_blocking(move || {
            let mut writer = this
                .writer
                .lock()
                .map_err(|_| AtlasError::Internal("Tantivy writer mutex poisoned".to_owned()))?;
            let write_res: AtlasResult<()> = (|| {
                writer.delete_term(Term::from_field_text(this.schema.doc_id, &document.doc_id));
                let tantivy_doc = to_tantivy_document(&this.schema, &document);
                writer.add_document(tantivy_doc).map_err(|e| {
                    AtlasError::Storage(format!("failed to add Tantivy document: {e}"))
                })?;
                writer.commit().map_err(|e| {
                    AtlasError::Storage(format!("failed to commit Tantivy index: {e}"))
                })?;
                Ok(())
            })();
            if let Err(err) = write_res {
                let _ = writer.rollback();
                return Err(err);
            }
            this.reader.reload().map_err(|e| {
                AtlasError::Storage(format!("failed to reload Tantivy reader: {e}"))
            })?;
            Ok(())
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("index_document task failed: {e}")))?
    }

    async fn remove_document(&self, doc_id: &str) -> AtlasResult<()> {
        if doc_id.trim().is_empty() {
            return Err(AtlasError::Validation(
                "doc_id must not be empty".to_owned(),
            ));
        }
        let this = self.clone();
        let doc_id = doc_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let mut writer = this
                .writer
                .lock()
                .map_err(|_| AtlasError::Internal("Tantivy writer mutex poisoned".to_owned()))?;
            let write_res: AtlasResult<()> = (|| {
                writer.delete_term(Term::from_field_text(this.schema.doc_id, &doc_id));
                writer.commit().map_err(|e| {
                    AtlasError::Storage(format!("failed to commit Tantivy delete: {e}"))
                })?;
                Ok(())
            })();
            if let Err(err) = write_res {
                let _ = writer.rollback();
                return Err(err);
            }
            this.reader.reload().map_err(|e| {
                AtlasError::Storage(format!("failed to reload Tantivy reader: {e}"))
            })?;
            Ok(())
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("remove_document task failed: {e}")))?
    }

    async fn rebuild_index(&self) -> AtlasResult<u64> {
        let storage = self.storage.as_ref().ok_or_else(|| {
            AtlasError::Config(
                "rebuild_index requires TantivySearchEngine initialized with SqliteStorage"
                    .to_owned(),
            )
        })?;

        let mut docs: Vec<SearchDocument> = Vec::new();

        // Build node->collections map and file->(tags, collections) lookup from storage.
        let collections = storage.list_collections().await?;
        let mut node_collections: HashMap<atlas_core::NodeId, Vec<CollectionId>> = HashMap::new();
        for col in &collections {
            let col_nodes = storage.list_collection_nodes(col.id).await?;
            for nid in col_nodes {
                node_collections.entry(nid).or_default().push(col.id);
            }
            docs.push(SearchDocument {
                doc_id: format!("collection:{}", col.id),
                target: SearchTarget::Collection,
                title: col.name.clone(),
                body: col.description.clone(),
                path: None,
                extension: None,
                size_bytes: None,
                modified_at: Some(col.created_at),
                tag_ids: Vec::new(),
                collection_ids: vec![col.id],
            });
        }

        // Index nodes and gather per-file tags & collections.
        let nodes = storage.list_nodes(None).await?;
        let mut file_tags: HashMap<FileId, Vec<TagId>> = HashMap::new();
        let mut file_collections: HashMap<FileId, Vec<CollectionId>> = HashMap::new();

        for node in &nodes {
            let node_tag_ids: Vec<TagId> = storage
                .tags_for_node(node.id)
                .await?
                .into_iter()
                .map(|t| t.id)
                .collect();
            let node_col_ids = node_collections.get(&node.id).cloned().unwrap_or_default();

            if let Some(fid) = node.file_id {
                file_tags.entry(fid).or_default().extend(&node_tag_ids);
                file_collections
                    .entry(fid)
                    .or_default()
                    .extend(&node_col_ids);
            }

            let target = if node.kind == "note" {
                SearchTarget::Note
            } else {
                SearchTarget::GraphNode
            };
            docs.push(SearchDocument {
                doc_id: format!("node:{}", node.id),
                target,
                title: node.title.clone(),
                body: None,
                path: None,
                extension: None,
                size_bytes: None,
                modified_at: Some(node.updated_at),
                tag_ids: node_tag_ids,
                collection_ids: node_col_ids,
            });
        }

        // Index files + extracted text.
        let files = storage.list_files(false).await?;
        for file in files {
            let extracted_text = storage.get_extracted_text(file.id).await?;
            let target = if extracted_text.is_some() {
                SearchTarget::DocumentText
            } else {
                SearchTarget::FileName
            };
            let mut tags = file_tags.remove(&file.id).unwrap_or_default();
            tags.sort();
            tags.dedup();
            let mut cols = file_collections.remove(&file.id).unwrap_or_default();
            cols.sort();
            cols.dedup();

            docs.push(SearchDocument {
                doc_id: format!("file:{}", file.id),
                target,
                title: file.name,
                body: extracted_text,
                path: Some(file.path),
                extension: file.extension,
                size_bytes: Some(file.size_bytes),
                modified_at: file.modified_at,
                tag_ids: tags,
                collection_ids: cols,
            });
        }

        // Index tags.
        let tags = storage.list_tags().await?;
        for tag in tags {
            docs.push(SearchDocument {
                doc_id: format!("tag:{}", tag.id),
                target: SearchTarget::Tag,
                title: tag.name,
                body: None,
                path: None,
                extension: None,
                size_bytes: None,
                modified_at: Some(tag.created_at),
                tag_ids: vec![tag.id],
                collection_ids: Vec::new(),
            });
        }

        // Index vocabulary entries (both English word and Korean meaning — spec.md 9.3).
        let decks = storage.list_decks().await?;
        for deck in decks {
            let vocab_items = storage.list_vocabulary_by_deck(deck.id).await?;
            for item in vocab_items {
                let mut body_parts = vec![item.meaning];
                if let Some(ex) = item.example {
                    if !ex.trim().is_empty() {
                        body_parts.push(ex);
                    }
                }
                if let Some(memo) = item.memo {
                    if !memo.trim().is_empty() {
                        body_parts.push(memo);
                    }
                }
                docs.push(SearchDocument {
                    doc_id: format!("vocab:{}", item.id),
                    target: SearchTarget::Vocabulary,
                    title: item.word,
                    body: Some(body_parts.join(" | ")),
                    path: None,
                    extension: None,
                    size_bytes: None,
                    modified_at: Some(item.created_at),
                    tag_ids: Vec::new(),
                    collection_ids: Vec::new(),
                });
            }
        }

        let this = self.clone();
        let rebuilt_count = tokio::task::spawn_blocking(move || -> AtlasResult<u64> {
            let mut writer = this
                .writer
                .lock()
                .map_err(|_| AtlasError::Internal("Tantivy writer mutex poisoned".to_owned()))?;
            let count = docs.len() as u64;
            let write_res: AtlasResult<()> = (|| {
                writer.delete_all_documents().map_err(|e| {
                    AtlasError::Storage(format!("failed to clear Tantivy index for rebuild: {e}"))
                })?;
                for document in &docs {
                    let tantivy_doc = to_tantivy_document(&this.schema, document);
                    writer.add_document(tantivy_doc).map_err(|e| {
                        AtlasError::Storage(format!("failed to add document during rebuild: {e}"))
                    })?;
                }
                writer.commit().map_err(|e| {
                    AtlasError::Storage(format!("failed to commit index rebuild: {e}"))
                })?;
                Ok(())
            })();
            if let Err(err) = write_res {
                let _ = writer.rollback();
                return Err(err);
            }
            this.reader
                .reload()
                .map_err(|e| AtlasError::Storage(format!("failed to reload index reader: {e}")))?;
            Ok(count)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("rebuild_index task failed: {e}")))??;

        tracing::info!(
            rebuilt_documents = rebuilt_count,
            "rebuilt Tantivy search index"
        );
        Ok(rebuilt_count)
    }
}

impl TantivySearchEngine {
    async fn build_file_search_document(
        &self,
        file: &FileRecord,
        extracted_text: Option<&str>,
    ) -> SearchDocument {
        let target = if extracted_text.is_some() {
            SearchTarget::DocumentText
        } else {
            SearchTarget::FileName
        };

        let mut tag_ids = Vec::new();
        let mut collection_ids = Vec::new();
        if let Some(storage) = &self.storage {
            if let Ok(nodes) = storage.list_nodes(Some("file")).await {
                let matching_nodes: Vec<_> = nodes
                    .into_iter()
                    .filter(|n| n.file_id == Some(file.id))
                    .collect();
                if !matching_nodes.is_empty() {
                    let collections = storage.list_collections().await.unwrap_or_default();
                    for node in &matching_nodes {
                        if let Ok(tags) = storage.tags_for_node(node.id).await {
                            tag_ids.extend(tags.into_iter().map(|t| t.id));
                        }
                        for col in &collections {
                            if let Ok(col_nodes) = storage.list_collection_nodes(col.id).await {
                                if col_nodes.contains(&node.id) {
                                    collection_ids.push(col.id);
                                }
                            }
                        }
                    }
                    tag_ids.sort();
                    tag_ids.dedup();
                    collection_ids.sort();
                    collection_ids.dedup();
                }
            }
        }

        SearchDocument {
            doc_id: format!("file:{}", file.id),
            target,
            title: file.name.clone(),
            body: extracted_text.map(str::to_owned),
            path: Some(file.path.clone()),
            extension: file.extension.clone(),
            size_bytes: Some(file.size_bytes),
            modified_at: file.modified_at,
            tag_ids,
            collection_ids,
        }
    }

    async fn stage_document(&self, document: &SearchDocument) -> AtlasResult<()> {
        validate_document(document)?;
        let this = self.clone();
        let document = document.clone();
        tokio::task::spawn_blocking(move || {
            let writer = this
                .writer
                .lock()
                .map_err(|_| AtlasError::Internal("Tantivy writer mutex poisoned".to_owned()))?;
            writer.delete_term(Term::from_field_text(this.schema.doc_id, &document.doc_id));
            let tantivy_doc = to_tantivy_document(&this.schema, &document);
            writer.add_document(tantivy_doc).map_err(|e| {
                AtlasError::Storage(format!("failed to stage Tantivy document: {e}"))
            })?;
            Ok(())
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("stage_document task failed: {e}")))?
    }

    async fn commit_and_reload(&self) -> AtlasResult<()> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut writer = this
                .writer
                .lock()
                .map_err(|_| AtlasError::Internal("Tantivy writer mutex poisoned".to_owned()))?;
            if let Err(err) = writer.commit() {
                let _ = writer.rollback();
                return Err(AtlasError::Storage(format!(
                    "failed to commit Tantivy index batch: {err}"
                )));
            }
            this.reader.reload().map_err(|e| {
                AtlasError::Storage(format!("failed to reload Tantivy reader: {e}"))
            })?;
            Ok(())
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("commit_and_reload task failed: {e}")))?
    }
}

#[async_trait]
impl SearchIndexSink for TantivySearchEngine {
    async fn index_file(&self, file: &FileRecord, extracted_text: Option<&str>) -> AtlasResult<()> {
        let document = self.build_file_search_document(file, extracted_text).await;
        self.index_document(&document).await
    }

    async fn index_file_staged(
        &self,
        file: &FileRecord,
        extracted_text: Option<&str>,
    ) -> AtlasResult<()> {
        let document = self.build_file_search_document(file, extracted_text).await;
        self.stage_document(&document).await
    }

    async fn flush(&self) -> AtlasResult<()> {
        self.commit_and_reload().await
    }

    async fn remove_file(&self, file_id: FileId) -> AtlasResult<()> {
        self.remove_document(&format!("file:{file_id}")).await
    }
}

fn clear_directory_contents(dir: &Path) -> AtlasResult<()> {
    for entry in std::fs::read_dir(dir)
        .map_err(|e| AtlasError::io("reading search index directory for recreation", e))?
    {
        let entry =
            entry.map_err(|e| AtlasError::io("iterating search index directory entries", e))?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|e| AtlasError::io("inspecting stale search index entry", e))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            std::fs::remove_file(&path)
                .map_err(|e| AtlasError::io("removing stale search index file", e))?;
        } else {
            std::fs::remove_dir_all(&path)
                .map_err(|e| AtlasError::io("removing stale search index subdirectory", e))?;
        }
    }
    Ok(())
}

fn validate_document(doc: &SearchDocument) -> AtlasResult<()> {
    if doc.doc_id.trim().is_empty() {
        return Err(AtlasError::Validation(
            "SearchDocument.doc_id must not be empty".to_owned(),
        ));
    }
    Ok(())
}

fn to_tantivy_document(schema: &AtlasSearchSchema, document: &SearchDocument) -> TantivyDocument {
    let mut tdoc = doc!(
        schema.doc_id => document.doc_id.as_str(),
        schema.target => target_to_slug(document.target),
        schema.title => document.title.as_str(),
        schema.title_ngram => document.title.as_str(),
        schema.has_size => u64::from(document.size_bytes.is_some()),
        schema.size_bytes => document.size_bytes.unwrap_or(0),
        schema.has_modified => u64::from(document.modified_at.is_some()),
        schema.modified_at_secs => document.modified_at.map_or(0, |dt| dt.timestamp()),
    );

    if let Some(body) = &document.body {
        tdoc.add_text(schema.body, body);
        tdoc.add_text(schema.body_ngram, body);
    }
    if let Some(path) = &document.path {
        let path_str = path.to_string_lossy();
        tdoc.add_text(schema.path, path_str.as_ref());
    }
    if let Some(ext) = &document.extension {
        let normalized_ext = ext.trim_start_matches('.').to_ascii_lowercase();
        if !normalized_ext.is_empty() {
            tdoc.add_text(schema.extension, normalized_ext);
        }
    }
    for tag_id in &document.tag_ids {
        tdoc.add_text(schema.tag_ids, tag_id.to_string());
    }
    for col_id in &document.collection_ids {
        tdoc.add_text(schema.collection_ids, col_id.to_string());
    }
    tdoc
}

fn build_tantivy_query(
    schema: &AtlasSearchSchema,
    query: &SearchQuery,
    parsed: &ParsedSearchInput,
) -> BooleanQuery {
    let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();

    // Positive text terms (AND across terms; OR across fields per term).
    let mut has_positive_clause = false;
    for term in &parsed.terms {
        if let Some(q) = build_term_across_fields(schema, term) {
            clauses.push((Occur::Must, q));
            has_positive_clause = true;
        }
    }

    // Phrases: require every whitespace token of the phrase in Tantivy (exact substring check runs post-search).
    for phrase in &parsed.phrases {
        for token in phrase.split_whitespace() {
            if let Some(q) = build_term_across_fields(schema, token) {
                clauses.push((Occur::Must, q));
                has_positive_clause = true;
            }
        }
    }

    // Excluded terms (`-term`).
    for excluded in &parsed.excluded_terms {
        if let Some(q) = build_term_across_fields(schema, excluded) {
            clauses.push((Occur::MustNot, q));
        }
    }

    // Target filters (union of explicit SearchFilter.targets and inline `target:` hints).
    let mut targets: Vec<SearchTarget> = query.filter.targets.clone();
    for t in &parsed.inline_targets {
        if !targets.contains(t) {
            targets.push(*t);
        }
    }
    if !targets.is_empty() {
        let target_clauses: Vec<(Occur, Box<dyn Query>)> = targets
            .into_iter()
            .map(|t| {
                let term = Term::from_field_text(schema.target, target_to_slug(t));
                (
                    Occur::Should,
                    Box::new(TermQuery::new(term, IndexRecordOption::Basic)) as Box<dyn Query>,
                )
            })
            .collect();
        clauses.push((Occur::Must, Box::new(BooleanQuery::new(target_clauses))));
    }

    // Extension filters (union of explicit SearchFilter.extensions and inline `ext:` hints).
    let mut exts: HashSet<String> = query
        .filter
        .extensions
        .iter()
        .chain(parsed.inline_extensions.iter())
        .map(|e| e.trim_start_matches('.').to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .collect();
    if !exts.is_empty() {
        let ext_clauses: Vec<(Occur, Box<dyn Query>)> = exts
            .drain()
            .map(|e| {
                let term = Term::from_field_text(schema.extension, &e);
                (
                    Occur::Should,
                    Box::new(TermQuery::new(term, IndexRecordOption::Basic)) as Box<dyn Query>,
                )
            })
            .collect();
        clauses.push((Occur::Must, Box::new(BooleanQuery::new(ext_clauses))));
    }

    // File size range filter.
    if query.filter.min_size_bytes.is_some() || query.filter.max_size_bytes.is_some() {
        clauses.push((
            Occur::Must,
            Box::new(TermQuery::new(
                Term::from_field_u64(schema.has_size, 1),
                IndexRecordOption::Basic,
            )),
        ));
        let lower = query
            .filter
            .min_size_bytes
            .map_or(Bound::Unbounded, Bound::Included);
        let upper = query
            .filter
            .max_size_bytes
            .map_or(Bound::Unbounded, Bound::Included);
        clauses.push((
            Occur::Must,
            Box::new(RangeQuery::new_u64_bounds(
                "size_bytes".to_owned(),
                lower,
                upper,
            )),
        ));
    }

    // Modified timestamp range filter.
    if query.filter.modified_after.is_some() || query.filter.modified_before.is_some() {
        clauses.push((
            Occur::Must,
            Box::new(TermQuery::new(
                Term::from_field_u64(schema.has_modified, 1),
                IndexRecordOption::Basic,
            )),
        ));
        let lower = query
            .filter
            .modified_after
            .map_or(Bound::Unbounded, |dt| Bound::Included(dt.timestamp()));
        let upper = query
            .filter
            .modified_before
            .map_or(Bound::Unbounded, |dt| Bound::Included(dt.timestamp()));
        clauses.push((
            Occur::Must,
            Box::new(RangeQuery::new_i64_bounds(
                "modified_at_secs".to_owned(),
                lower,
                upper,
            )),
        ));
    }

    // Tag filters (must match every required tag).
    for tag_id in &query.filter.tag_ids {
        let term = Term::from_field_text(schema.tag_ids, &tag_id.to_string());
        clauses.push((
            Occur::Must,
            Box::new(TermQuery::new(term, IndexRecordOption::Basic)),
        ));
    }

    // Collection filters (must match every required collection).
    for col_id in &query.filter.collection_ids {
        let term = Term::from_field_text(schema.collection_ids, &col_id.to_string());
        clauses.push((
            Occur::Must,
            Box::new(TermQuery::new(term, IndexRecordOption::Basic)),
        ));
    }

    // Pure filter-only (or empty) query needs an explicit AllQuery anchor for Tantivy.
    if !has_positive_clause {
        clauses.push((Occur::Must, Box::new(AllQuery)));
    }

    BooleanQuery::new(clauses)
}

fn build_term_across_fields(schema: &AtlasSearchSchema, raw_term: &str) -> Option<Box<dyn Query>> {
    let lower = raw_term.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }

    let mut should: Vec<(Occur, Box<dyn Query>)> = Vec::new();

    // Exact whole-word boosts on title and body.
    should.push((
        Occur::Should,
        Box::new(BoostQuery::new(
            Box::new(TermQuery::new(
                Term::from_field_text(schema.title, &lower),
                IndexRecordOption::WithFreqs,
            )),
            3.0,
        )),
    ));
    should.push((
        Occur::Should,
        Box::new(BoostQuery::new(
            Box::new(TermQuery::new(
                Term::from_field_text(schema.body, &lower),
                IndexRecordOption::WithFreqs,
            )),
            1.5,
        )),
    ));

    // Exact extension match (e.g. searching "rs" or "md").
    let ext_candidate = lower.trim_start_matches('.');
    if !ext_candidate.is_empty() {
        should.push((
            Occur::Should,
            Box::new(BoostQuery::new(
                Box::new(TermQuery::new(
                    Term::from_field_text(schema.extension, ext_candidate),
                    IndexRecordOption::Basic,
                )),
                2.0,
            )),
        ));
    }

    // N-gram substring queries on title_ngram, body_ngram, and path (supports Korean & partial names).
    if let Some(q) = build_ngram_field_query(schema.title_ngram, &lower) {
        should.push((Occur::Should, Box::new(BoostQuery::new(q, 2.0))));
    }
    if let Some(q) = build_ngram_field_query(schema.body_ngram, &lower) {
        should.push((Occur::Should, Box::new(BoostQuery::new(q, 1.0))));
    }
    if let Some(q) = build_ngram_field_query(schema.path, &lower) {
        should.push((Occur::Should, Box::new(BoostQuery::new(q, 1.2))));
    }

    Some(Box::new(BooleanQuery::new(should)))
}

fn build_ngram_field_query(
    field: tantivy::schema::Field,
    lower_term: &str,
) -> Option<Box<dyn Query>> {
    let chars: Vec<char> = lower_term.chars().take(MAX_NGRAM_QUERY_CHARS).collect();
    if chars.is_empty() {
        return None;
    }
    if chars.len() <= 3 {
        let short: String = chars.iter().collect();
        let term = Term::from_field_text(field, &short);
        return Some(Box::new(TermQuery::new(term, IndexRecordOption::WithFreqs)));
    }

    let mut must_grams: Vec<(Occur, Box<dyn Query>)> = Vec::with_capacity(chars.len() - 2);
    for window in chars.windows(3) {
        let gram: String = window.iter().collect();
        let term = Term::from_field_text(field, &gram);
        must_grams.push((
            Occur::Must,
            Box::new(TermQuery::new(term, IndexRecordOption::WithFreqs)),
        ));
    }
    Some(Box::new(BooleanQuery::new(must_grams)))
}

fn matches_all_phrases(
    phrases: &[String],
    title: &str,
    body: Option<&str>,
    path: Option<&str>,
) -> bool {
    let title_lower = title.to_lowercase();
    let body_lower = body.map(str::to_lowercase);
    let path_lower = path.map(str::to_lowercase);

    phrases.iter().all(|phrase| {
        let needle = phrase.to_lowercase();
        title_lower.contains(&needle)
            || body_lower.as_deref().is_some_and(|b| b.contains(&needle))
            || path_lower.as_deref().is_some_and(|p| p.contains(&needle))
    })
}

fn sort_candidates(candidates: &mut [ScoredCandidate], sort: SearchSort) {
    candidates.sort_by(|a, b| {
        let primary = match sort {
            SearchSort::Relevance => b.score.total_cmp(&a.score),
            SearchSort::ModifiedDesc => b.modified_at_secs.cmp(&a.modified_at_secs),
            SearchSort::ModifiedAsc => a.modified_at_secs.cmp(&b.modified_at_secs),
            SearchSort::SizeDesc => b.size_bytes.cmp(&a.size_bytes),
            SearchSort::SizeAsc => a.size_bytes.cmp(&b.size_bytes),
            SearchSort::TitleAsc => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
        };
        primary
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            .then_with(|| a.doc_id.cmp(&b.doc_id))
    });
}

fn first_str(doc: &TantivyDocument, field: tantivy::schema::Field) -> Option<String> {
    doc.get_first(field)
        .and_then(|v| v.as_str())
        .map(str::to_owned)
}

fn first_u64(doc: &TantivyDocument, field: tantivy::schema::Field) -> Option<u64> {
    doc.get_first(field).and_then(|v| v.as_u64())
}

fn first_i64(doc: &TantivyDocument, field: tantivy::schema::Field) -> Option<i64> {
    doc.get_first(field).and_then(|v| v.as_i64())
}
