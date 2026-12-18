//! Tantivy schema and Unicode/Korean-capable tokenizer definitions for Atlas Search (spec.md 9.2).

use tantivy::schema::{
    Field, IndexRecordOption, Schema, TextFieldIndexing, TextOptions, FAST, INDEXED, STORED, STRING,
};
use tantivy::tokenizer::{LowerCaser, NgramTokenizer, SimpleTokenizer, TextAnalyzer};
use tantivy::Index;

use crate::SearchTarget;

/// Whole-word lowercase tokenizer name.
pub const TOKENIZER_WORD: &str = "atlas_word";

/// Substring n-gram (1..=3 chars) lowercase tokenizer supporting Korean/CJK and partial filenames.
pub const TOKENIZER_NGRAM: &str = "atlas_ngram";

/// Compiled Tantivy schema and field handles for Atlas Search.
#[derive(Debug, Clone)]
pub struct AtlasSearchSchema {
    /// Underlying Tantivy schema.
    pub schema: Schema,
    /// Exact document identifier (`STRING | STORED`).
    pub doc_id: Field,
    /// Exact [`SearchTarget`] slug (`STRING | STORED`).
    pub target: Field,
    /// Word-tokenized and stored title.
    pub title: Field,
    /// N-gram tokenized title for partial filename and Korean/CJK substring search.
    pub title_ngram: Field,
    /// Word-tokenized and stored body text (extracted content, notes, vocabulary meanings).
    pub body: Field,
    /// N-gram tokenized body for Korean/CJK and substring search.
    pub body_ngram: Field,
    /// N-gram tokenized and stored local path string.
    pub path: Field,
    /// Exact lowercase file extension (`STRING | STORED`).
    pub extension: Field,
    /// File byte size (`u64`, indexed + fast + stored).
    pub size_bytes: Field,
    /// Presence marker (`0` or `1`) for `size_bytes`.
    pub has_size: Field,
    /// Last modified UTC Unix timestamp in seconds (`i64`, indexed + fast + stored).
    pub modified_at_secs: Field,
    /// Presence marker (`0` or `1`) for `modified_at_secs`.
    pub has_modified: Field,
    /// Multi-valued tag UUID strings (`STRING | STORED`).
    pub tag_ids: Field,
    /// Multi-valued collection UUID strings (`STRING | STORED`).
    pub collection_ids: Field,
}

impl AtlasSearchSchema {
    /// Builds the Atlas Search Tantivy schema.
    #[must_use]
    pub fn build() -> Self {
        let mut builder = Schema::builder();

        let word_stored = TextOptions::default().set_stored().set_indexing_options(
            TextFieldIndexing::default()
                .set_tokenizer(TOKENIZER_WORD)
                .set_index_option(IndexRecordOption::WithFreqsAndPositions),
        );
        let ngram_indexed = TextOptions::default().set_indexing_options(
            TextFieldIndexing::default()
                .set_tokenizer(TOKENIZER_NGRAM)
                .set_index_option(IndexRecordOption::WithFreqs),
        );
        let ngram_stored = TextOptions::default().set_stored().set_indexing_options(
            TextFieldIndexing::default()
                .set_tokenizer(TOKENIZER_NGRAM)
                .set_index_option(IndexRecordOption::WithFreqs),
        );

        let doc_id = builder.add_text_field("doc_id", STRING | STORED);
        let target = builder.add_text_field("target", STRING | STORED);
        let title = builder.add_text_field("title", word_stored.clone());
        let title_ngram = builder.add_text_field("title_ngram", ngram_indexed.clone());
        let body = builder.add_text_field("body", word_stored);
        let body_ngram = builder.add_text_field("body_ngram", ngram_indexed);
        let path = builder.add_text_field("path", ngram_stored);
        let extension = builder.add_text_field("extension", STRING | STORED);
        let size_bytes = builder.add_u64_field("size_bytes", INDEXED | FAST | STORED);
        let has_size = builder.add_u64_field("has_size", INDEXED | STORED);
        let modified_at_secs = builder.add_i64_field("modified_at_secs", INDEXED | FAST | STORED);
        let has_modified = builder.add_u64_field("has_modified", INDEXED | STORED);
        let tag_ids = builder.add_text_field("tag_ids", STRING | STORED);
        let collection_ids = builder.add_text_field("collection_ids", STRING | STORED);

        let schema = builder.build();

        Self {
            schema,
            doc_id,
            target,
            title,
            title_ngram,
            body,
            body_ngram,
            path,
            extension,
            size_bytes,
            has_size,
            modified_at_secs,
            has_modified,
            tag_ids,
            collection_ids,
        }
    }

    /// Registers Atlas custom tokenizers on `index`.
    pub fn register_tokenizers(index: &Index) {
        let word_analyzer = TextAnalyzer::builder(SimpleTokenizer::default())
            .filter(LowerCaser)
            .build();
        index.tokenizers().register(TOKENIZER_WORD, word_analyzer);

        if let Ok(ngram) = NgramTokenizer::new(1, 3, false) {
            let ngram_analyzer = TextAnalyzer::builder(ngram).filter(LowerCaser).build();
            index.tokenizers().register(TOKENIZER_NGRAM, ngram_analyzer);
        }
    }
}

/// Converts a [`SearchTarget`] variant into its stable Tantivy index slug.
#[must_use]
pub const fn target_to_slug(target: SearchTarget) -> &'static str {
    match target {
        SearchTarget::FileName => "file_name",
        SearchTarget::FilePath => "file_path",
        SearchTarget::Extension => "extension",
        SearchTarget::FileSize => "file_size",
        SearchTarget::ModifiedDate => "modified_date",
        SearchTarget::DocumentText => "document_text",
        SearchTarget::Note => "note",
        SearchTarget::GraphNode => "graph_node",
        SearchTarget::Tag => "tag",
        SearchTarget::Collection => "collection",
        SearchTarget::Vocabulary => "vocabulary",
    }
}

/// Parses a Tantivy target slug back into [`SearchTarget`].
#[must_use]
pub fn slug_to_target(slug: &str) -> Option<SearchTarget> {
    match slug {
        "file_name" => Some(SearchTarget::FileName),
        "file_path" => Some(SearchTarget::FilePath),
        "extension" => Some(SearchTarget::Extension),
        "file_size" => Some(SearchTarget::FileSize),
        "modified_date" => Some(SearchTarget::ModifiedDate),
        "document_text" => Some(SearchTarget::DocumentText),
        "note" => Some(SearchTarget::Note),
        "graph_node" => Some(SearchTarget::GraphNode),
        "tag" => Some(SearchTarget::Tag),
        "collection" => Some(SearchTarget::Collection),
        "vocabulary" => Some(SearchTarget::Vocabulary),
        _ => None,
    }
}
