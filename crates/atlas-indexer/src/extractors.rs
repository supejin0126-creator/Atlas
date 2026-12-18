//! Local filesystem metadata and bounded plain-text/markup content extractors
//! (spec.md Sections 7.4, 8.3, and 18.2).
//!
//! Guarantees:
//! - Strictly read-only: never modifies source files.
//! - Non-blocking: all filesystem I/O runs inside [`tokio::task::spawn_blocking`].
//! - Resource-bounded: content extraction streams at most `max_bytes` via `Read::take`
//!   with clean UTF-8 character-boundary truncation.
//! - Privacy-safe: extracted text is never emitted to `tracing::` logs.

use std::fmt;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};

use atlas_core::{AtlasError, AtlasResult};

use crate::{ContentExtractor, ExtractedContent, ExtractedMetadata, MetadataExtractor};

const HASH_BUFFER_BYTES: usize = 64 * 1024;
const HARD_MAX_EXTRACT_BYTES: u64 = 64 * 1024 * 1024;

const SUPPORTED_TEXT_EXTENSIONS: &[&str] = &[
    // Plain text & documentation
    "txt", "md", "markdown", "rst", "log", "tex", "org", // Structured text & config
    "json", "jsonl", "csv", "tsv", "yaml", "yml", "toml", "ini", "cfg", "conf", "env",
    // Markup (tag-stripped)
    "html", "htm", "xml", "xhtml", "svg", // Source code
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "java", "kt", "kts", "c", "h", "cpp",
    "hpp", "cc", "cs", "rb", "php", "sh", "bash", "zsh", "ps1", "sql", "css", "scss", "sass",
    "less", "vue", "svelte", "gradle",
];

/// Read-only local filesystem metadata extractor with optional streaming SHA-256 hashing.
#[derive(Debug, Clone)]
pub struct LocalMetadataExtractor {
    compute_hash: bool,
    max_hash_file_bytes: Option<u64>,
}

impl Default for LocalMetadataExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalMetadataExtractor {
    /// Creates a metadata extractor with streaming SHA-256 hashing enabled.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            compute_hash: true,
            max_hash_file_bytes: None,
        }
    }

    /// Creates a metadata extractor that skips content hashing for fast metadata-only scans.
    #[must_use]
    pub const fn without_hash() -> Self {
        Self {
            compute_hash: false,
            max_hash_file_bytes: None,
        }
    }

    /// Skips SHA-256 computation for files larger than `max_bytes` (still returns all other metadata).
    #[must_use]
    pub const fn with_max_hash_file_bytes(mut self, max_bytes: u64) -> Self {
        self.max_hash_file_bytes = Some(max_bytes);
        self
    }

    fn extract_sync(&self, path: &Path) -> AtlasResult<ExtractedMetadata> {
        if path.as_os_str().is_empty() {
            return Err(AtlasError::Validation(
                "metadata extraction path must not be empty".to_owned(),
            ));
        }

        let meta = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(AtlasError::NotFound {
                    entity: "File".to_owned(),
                    id: path.display().to_string(),
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(AtlasError::PermissionDenied(
                    "permission denied reading file metadata".to_owned(),
                ));
            }
            Err(err) => return Err(AtlasError::io("reading file metadata", err)),
        };

        if !meta.is_file() {
            return Err(AtlasError::Validation(
                "metadata extraction requires a regular file".to_owned(),
            ));
        }

        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AtlasError::Validation("cannot determine file name for path".to_owned())
            })?;

        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .filter(|s| !s.is_empty());

        let size_bytes = meta.len();
        let modified_at = meta.modified().ok().map(DateTime::<Utc>::from);

        let should_hash =
            self.compute_hash && self.max_hash_file_bytes.is_none_or(|cap| size_bytes <= cap);

        let content_hash = if should_hash {
            Some(compute_sha256_streaming(path)?)
        } else {
            None
        };

        tracing::debug!(
            size_bytes,
            has_hash = content_hash.is_some(),
            extension = extension.as_deref().unwrap_or(""),
            "extracted local file metadata"
        );

        Ok(ExtractedMetadata {
            path: path.to_path_buf(),
            name,
            extension,
            size_bytes,
            content_hash,
            modified_at,
        })
    }
}

#[async_trait]
impl MetadataExtractor for LocalMetadataExtractor {
    async fn extract_metadata(&self, path: &Path) -> AtlasResult<ExtractedMetadata> {
        let this = self.clone();
        let target = path.to_path_buf();
        tokio::task::spawn_blocking(move || this.extract_sync(&target))
            .await
            .map_err(|e| AtlasError::Internal(format!("metadata extraction task failed: {e}")))?
    }
}

fn compute_sha256_streaming(path: &Path) -> AtlasResult<String> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(AtlasError::NotFound {
                entity: "File".to_owned(),
                id: path.display().to_string(),
            });
        }
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(AtlasError::PermissionDenied(
                "permission denied opening file for hashing".to_owned(),
            ));
        }
        Err(err) => return Err(AtlasError::io("opening file for SHA-256 hash", err)),
    };

    let mut reader = BufReader::with_capacity(HASH_BUFFER_BYTES, file);
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; HASH_BUFFER_BYTES];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| AtlasError::io("reading file for SHA-256 hash", e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Bounded plain-text, code, Markdown, JSON/CSV, and HTML/XML content extractor.
#[derive(Debug, Clone, Default)]
pub struct PlainTextContentExtractor;

impl PlainTextContentExtractor {
    /// Creates a new [`PlainTextContentExtractor`].
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    fn extract_sync(path: &Path, max_bytes: u64) -> AtlasResult<ExtractedContent> {
        if path.as_os_str().is_empty() {
            return Err(AtlasError::Validation(
                "content extraction path must not be empty".to_owned(),
            ));
        }
        if max_bytes == 0 {
            return Err(AtlasError::Validation(
                "content extraction max_bytes must be >= 1".to_owned(),
            ));
        }

        let effective_max = max_bytes.min(HARD_MAX_EXTRACT_BYTES);
        let max_usize = usize::try_from(effective_max).map_err(|_| {
            AtlasError::ResourceLimitExceeded(
                "max_bytes exceeds platform addressable memory".to_owned(),
            )
        })?;

        let meta = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(AtlasError::NotFound {
                    entity: "File".to_owned(),
                    id: path.display().to_string(),
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(AtlasError::PermissionDenied(
                    "permission denied reading file metadata for extraction".to_owned(),
                ));
            }
            Err(err) => return Err(AtlasError::io("reading file metadata for extraction", err)),
        };

        if !meta.is_file() {
            return Err(AtlasError::Validation(
                "content extraction requires a regular file".to_owned(),
            ));
        }

        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();

        if !SUPPORTED_TEXT_EXTENSIONS.contains(&ext.as_str()) {
            return Err(AtlasError::UnsupportedFormat(format!(
                "unsupported extension '.{ext}' for plain-text extraction"
            )));
        }

        let file = match File::open(path) {
            Ok(f) => f,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(AtlasError::NotFound {
                    entity: "File".to_owned(),
                    id: path.display().to_string(),
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(AtlasError::PermissionDenied(
                    "permission denied opening file for content extraction".to_owned(),
                ));
            }
            Err(err) => return Err(AtlasError::io("opening file for content extraction", err)),
        };

        let read_limit = effective_max.saturating_add(1);
        let initial_cap = max_usize.min(meta.len().min(usize::MAX as u64) as usize);
        let mut buf = Vec::with_capacity(initial_cap);
        file.take(read_limit)
            .read_to_end(&mut buf)
            .map_err(|e| AtlasError::io("reading bounded content bytes", e))?;

        let truncated = buf.len() > max_usize || meta.len() > effective_max;
        if buf.len() > max_usize {
            buf.truncate(max_usize);
        }

        if buf.contains(&0) {
            return Err(AtlasError::UnsupportedFormat(
                "binary or NUL-containing file is not supported for text extraction".to_owned(),
            ));
        }

        let raw_text = decode_utf8_bounded(&buf, truncated).ok_or_else(|| {
            AtlasError::UnsupportedFormat("file is not valid UTF-8 text".to_owned())
        })?;

        let (format, normalized) = match ext.as_str() {
            "html" | "htm" | "xml" | "xhtml" | "svg" => {
                (format!("text/{ext}"), strip_markup_and_normalize(&raw_text))
            }
            "md" | "markdown" => ("text/markdown".to_owned(), normalize_plain_text(&raw_text)),
            "json" | "jsonl" => (
                "application/json".to_owned(),
                normalize_plain_text(&raw_text),
            ),
            "csv" | "tsv" => ("text/csv".to_owned(), normalize_plain_text(&raw_text)),
            _ => ("text/plain".to_owned(), normalize_plain_text(&raw_text)),
        };

        tracing::debug!(
            format = %format,
            bytes_read = buf.len(),
            truncated,
            "extracted normalized text content"
        );

        Ok(ExtractedContent {
            format,
            text: normalized,
            truncated,
        })
    }
}

#[async_trait]
impl ContentExtractor for PlainTextContentExtractor {
    fn supports_extension(&self, extension: &str) -> bool {
        let lower = extension.trim_start_matches('.').to_ascii_lowercase();
        SUPPORTED_TEXT_EXTENSIONS.contains(&lower.as_str())
    }

    async fn extract_content(&self, path: &Path, max_bytes: u64) -> AtlasResult<ExtractedContent> {
        let target = path.to_path_buf();
        tokio::task::spawn_blocking(move || Self::extract_sync(&target, max_bytes))
            .await
            .map_err(|e| AtlasError::Internal(format!("content extraction task failed: {e}")))?
    }
}

/// Extensible registry dispatching content extraction by file extension.
#[derive(Clone, Default)]
pub struct ContentExtractorRegistry {
    extractors: Vec<Arc<dyn ContentExtractor>>,
}

impl fmt::Debug for ContentExtractorRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ContentExtractorRegistry")
            .field("extractor_count", &self.extractors.len())
            .finish()
    }
}

impl ContentExtractorRegistry {
    /// Creates an empty registry with no extractors registered.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            extractors: Vec::new(),
        }
    }

    /// Creates a registry pre-populated with Atlas's built-in [`PlainTextContentExtractor`].
    #[must_use]
    pub fn with_defaults() -> Self {
        let mut reg = Self::new();
        reg.register(Arc::new(PlainTextContentExtractor::new()));
        reg
    }

    /// Registers an additional [`ContentExtractor`] implementation.
    pub fn register(&mut self, extractor: Arc<dyn ContentExtractor>) {
        self.extractors.push(extractor);
    }

    /// Returns the number of registered extractors.
    #[must_use]
    pub fn len(&self) -> usize {
        self.extractors.len()
    }

    /// Returns `true` if no extractors are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.extractors.is_empty()
    }
}

#[async_trait]
impl ContentExtractor for ContentExtractorRegistry {
    fn supports_extension(&self, extension: &str) -> bool {
        self.extractors
            .iter()
            .any(|ext| ext.supports_extension(extension))
    }

    async fn extract_content(&self, path: &Path, max_bytes: u64) -> AtlasResult<ExtractedContent> {
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();

        if extension.is_empty() {
            return Err(AtlasError::UnsupportedFormat(
                "file has no extension for content extraction".to_owned(),
            ));
        }

        let extractor = self
            .extractors
            .iter()
            .find(|ext| ext.supports_extension(&extension))
            .cloned()
            .ok_or_else(|| {
                AtlasError::UnsupportedFormat(format!(
                    "no content extractor registered for extension '.{extension}'"
                ))
            })?;

        extractor.extract_content(path, max_bytes).await
    }
}

fn decode_utf8_bounded(bytes: &[u8], truncated: bool) -> Option<String> {
    match std::str::from_utf8(bytes) {
        Ok(s) => Some(s.to_owned()),
        Err(err) => {
            if truncated && err.error_len().is_none() {
                std::str::from_utf8(&bytes[..err.valid_up_to()])
                    .ok()
                    .map(str::to_owned)
            } else {
                None
            }
        }
    }
}

fn normalize_plain_text(raw: &str) -> String {
    let unified = raw.replace("\r\n", "\n").replace('\r', "\n");
    unified
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Strips HTML/XML tags (including `<script>` and `<style>` blocks) and decodes common entities.
fn strip_markup_and_normalize(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    let mut in_tag = false;
    let mut tag_buf = String::new();
    let mut skip_block: Option<&'static str> = None;

    for ch in raw.chars() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let tag_lower = tag_buf.trim().to_ascii_lowercase();
                if let Some(end_tag) = skip_block {
                    if tag_lower.starts_with(end_tag) {
                        skip_block = None;
                    }
                } else if tag_lower.starts_with("script")
                    && !tag_lower.ends_with('/')
                    && tag_lower
                        .chars()
                        .nth(6)
                        .is_none_or(|c| c.is_whitespace() || c == '>')
                {
                    skip_block = Some("/script");
                } else if tag_lower.starts_with("style")
                    && !tag_lower.ends_with('/')
                    && tag_lower
                        .chars()
                        .nth(5)
                        .is_none_or(|c| c.is_whitespace() || c == '>')
                {
                    skip_block = Some("/style");
                }
                tag_buf.clear();
                if skip_block.is_none() && !cleaned.ends_with(' ') && !cleaned.is_empty() {
                    cleaned.push(' ');
                }
            } else {
                tag_buf.push(ch);
            }
            continue;
        }

        if ch == '<' {
            in_tag = true;
            tag_buf.clear();
            continue;
        }

        if skip_block.is_none() {
            cleaned.push(ch);
        }
    }

    let decoded = cleaned
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");

    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_metadata_extractor_reads_size_extension_and_sha256_without_modifying_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("Notes.MD");
        let payload = b"Local-First Atlas Metadata Test";
        tokio::fs::write(&path, payload).await.expect("write");

        let extractor = LocalMetadataExtractor::new();
        let meta = extractor.extract_metadata(&path).await.expect("extract");
        assert_eq!(meta.name, "Notes.MD");
        assert_eq!(meta.extension.as_deref(), Some("md"));
        assert_eq!(meta.size_bytes, payload.len() as u64);
        assert!(meta.modified_at.is_some());
        let hash = meta.content_hash.expect("sha256 hash");
        assert_eq!(hash.len(), 64);

        // Source file untouched
        assert_eq!(tokio::fs::read(&path).await.expect("read"), payload);

        // Without-hash mode skips hashing
        let no_hash = LocalMetadataExtractor::without_hash()
            .extract_metadata(&path)
            .await
            .expect("no hash");
        assert!(no_hash.content_hash.is_none());

        // Missing file and directory rejected cleanly
        assert!(matches!(
            extractor
                .extract_metadata(&dir.path().join("missing.md"))
                .await,
            Err(AtlasError::NotFound { .. })
        ));
        assert!(matches!(
            extractor.extract_metadata(dir.path()).await,
            Err(AtlasError::Validation(_))
        ));
    }

    #[tokio::test]
    async fn plain_text_extractor_handles_markdown_html_truncation_and_rejects_binary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let md_path = dir.path().join("doc.md");
        let html_path = dir.path().join("page.html");
        let korean_path = dir.path().join("ko.txt");
        let bin_path = dir.path().join("fake.txt");

        tokio::fs::write(&md_path, "# Title\r\nLine 2   \r\n")
            .await
            .expect("write md");
        tokio::fs::write(
            &html_path,
            "<html><head><style>body{color:red}</style><script>alert(1)</script></head><body><h1>Hello</h1><p>Atlas &amp; Friends</p></body></html>",
        )
        .await
        .expect("write html");
        tokio::fs::write(&korean_path, "가나다라마바사")
            .await
            .expect("write korean");
        tokio::fs::write(&bin_path, b"abc\x00def")
            .await
            .expect("write bin");

        let registry = ContentExtractorRegistry::with_defaults();
        assert!(registry.supports_extension("md"));
        assert!(registry.supports_extension(".HTML"));
        assert!(!registry.supports_extension("exe"));

        let md = registry
            .extract_content(&md_path, 4096)
            .await
            .expect("extract md");
        assert_eq!(md.format, "text/markdown");
        assert!(!md.truncated);
        assert_eq!(md.text, "# Title\nLine 2");

        let html = registry
            .extract_content(&html_path, 4096)
            .await
            .expect("extract html");
        assert_eq!(html.format, "text/html");
        assert_eq!(html.text, "Hello Atlas & Friends");

        // 10-byte limit splits a 3-byte Hangul char cleanly at boundary (9 bytes = "가나다")
        let ko = registry
            .extract_content(&korean_path, 10)
            .await
            .expect("extract korean");
        assert!(ko.truncated);
        assert_eq!(ko.text, "가나다");

        // Binary/NUL file rejected gracefully
        assert!(matches!(
            registry.extract_content(&bin_path, 4096).await,
            Err(AtlasError::UnsupportedFormat(_))
        ));
    }
}
