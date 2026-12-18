//! Isolated, size-bounded safe file previewer (spec.md Sections 7.2 & 17.1).
//!
//! Guarantees:
//! - Reads at most `max_bytes` (default 64 KiB) via streaming `Read::take` so large files
//!   never cause unbounded memory allocation.
//! - Executes blocking I/O on Tokio's blocking thread pool (`spawn_blocking`).
//! - Uses pure-Rust magic-byte & header inspection without invoking unsafe native decoders.
//! - Wraps textual preview payloads in [`Redacted`] and never logs file contents.
//! - Enforces optional root-directory confinement via [`validate_within_root`].

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use atlas_core::{normalize_lexical, validate_within_root, AtlasError, AtlasResult, Redacted};

/// Default maximum preview payload size (64 KiB).
pub const DEFAULT_MAX_PREVIEW_BYTES: usize = 64 * 1024;

/// Hard upper bound for preview buffer size (4 MiB) to prevent accidental OOM.
pub const MAX_ALLOWED_PREVIEW_BYTES: usize = 4 * 1024 * 1024;

/// High-level preview category inferred from magic bytes, UTF-8 validity, and extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewKind {
    /// Plain UTF-8 text or source code.
    Text,
    /// Markdown document.
    Markdown,
    /// JSON document.
    Json,
    /// Comma-separated values file.
    Csv,
    /// Image file represented via safe header metadata only (no unsafe decoding).
    ImageMetadata,
    /// Audio file represented via safe header metadata only (no unsafe decoding).
    AudioMetadata,
    /// Binary or unrecognized file format.
    Unsupported,
}

/// Non-sensitive metadata extracted safely from file headers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewMetadata {
    /// Best-effort MIME hint inferred from magic bytes or extension.
    pub mime_hint: String,
    /// Image pixel width when safely parsed from header (PNG/GIF/BMP).
    pub width: Option<u32>,
    /// Image pixel height when safely parsed from header (PNG/GIF/BMP).
    pub height: Option<u32>,
    /// True if an MP3 ID3v2 header was detected.
    pub has_id3_tag: Option<bool>,
}

/// Safe preview snapshot returned by [`FilePreviewer`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePreview {
    /// Resolved path of the previewed file.
    pub path: PathBuf,
    /// Classified preview kind.
    pub kind: PreviewKind,
    /// Total file size on disk in bytes.
    pub total_size_bytes: u64,
    /// Number of bytes actually read into the bounded preview buffer.
    pub bytes_read: usize,
    /// True when the file exceeded the preview byte limit.
    pub truncated: bool,
    /// UTF-8 text preview payload wrapped in [`Redacted`] to prevent accidental logging.
    pub text: Option<Redacted<String>>,
    /// Safe non-sensitive header metadata.
    pub metadata: PreviewMetadata,
}

/// Asynchronous contract for safe, isolated local file previews.
#[async_trait]
pub trait FilePreviewer: Send + Sync {
    /// Produces a bounded, safe preview for `path`.
    async fn preview(&self, path: &Path) -> AtlasResult<FilePreview>;
}

/// Safe local file previewer with configurable byte limit and optional root confinement.
#[derive(Debug, Clone)]
pub struct SafeFilePreviewer {
    max_bytes: usize,
    allowed_root: Option<PathBuf>,
}

impl Default for SafeFilePreviewer {
    fn default() -> Self {
        Self::new()
    }
}

impl SafeFilePreviewer {
    /// Creates a previewer with the default 64 KiB read limit and no root restriction.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_PREVIEW_BYTES,
            allowed_root: None,
        }
    }

    /// Creates a previewer with a custom bounded byte limit (`1..=MAX_ALLOWED_PREVIEW_BYTES`).
    pub fn with_max_bytes(max_bytes: usize) -> AtlasResult<Self> {
        if max_bytes == 0 || max_bytes > MAX_ALLOWED_PREVIEW_BYTES {
            return Err(AtlasError::Validation(format!(
                "preview max_bytes must be within 1..={MAX_ALLOWED_PREVIEW_BYTES}, got {max_bytes}"
            )));
        }
        Ok(Self {
            max_bytes,
            allowed_root: None,
        })
    }

    /// Restricts previews to files residing inside `root` (defending against traversal & symlink escapes).
    #[must_use]
    pub fn with_allowed_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.allowed_root = Some(root.into());
        self
    }

    /// Returns the configured maximum byte limit.
    #[must_use]
    pub const fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Returns the optional allowed root directory.
    #[must_use]
    pub fn allowed_root(&self) -> Option<&Path> {
        self.allowed_root.as_deref()
    }

    fn preview_sync(&self, path: &Path) -> AtlasResult<FilePreview> {
        if path.as_os_str().is_empty() {
            return Err(AtlasError::Validation(
                "preview path must not be empty".to_owned(),
            ));
        }

        let resolved = match &self.allowed_root {
            Some(root) => validate_within_root(root, path)?,
            None => normalize_lexical(path)?,
        };

        let meta = match std::fs::metadata(&resolved) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(AtlasError::NotFound {
                    entity: "File".to_owned(),
                    id: resolved.display().to_string(),
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(AtlasError::PermissionDenied(
                    "permission denied reading file metadata for preview".to_owned(),
                ));
            }
            Err(err) => return Err(AtlasError::io("reading file metadata for preview", err)),
        };

        if meta.is_dir() {
            return Err(AtlasError::Validation(
                "cannot generate file preview for a directory".to_owned(),
            ));
        }

        let total_size_bytes = meta.len();
        let read_limit = (self.max_bytes as u64).saturating_add(1);

        let file = match File::open(&resolved) {
            Ok(f) => f,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(AtlasError::NotFound {
                    entity: "File".to_owned(),
                    id: resolved.display().to_string(),
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(AtlasError::PermissionDenied(
                    "permission denied opening file for preview".to_owned(),
                ));
            }
            Err(err) => return Err(AtlasError::io("opening file for preview", err)),
        };

        let mut buf = Vec::with_capacity(self.max_bytes.min(total_size_bytes as usize));
        file.take(read_limit)
            .read_to_end(&mut buf)
            .map_err(|e| AtlasError::io("reading bounded preview bytes", e))?;

        let truncated = buf.len() > self.max_bytes || total_size_bytes > self.max_bytes as u64;
        if buf.len() > self.max_bytes {
            buf.truncate(self.max_bytes);
        }
        let bytes_read = buf.len();

        let ext = resolved
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);

        let (kind, text, metadata) = classify_preview(&buf, ext.as_deref(), truncated);

        tracing::debug!(
            ?kind,
            total_size_bytes,
            bytes_read,
            truncated,
            "generated safe file preview"
        );

        Ok(FilePreview {
            path: resolved,
            kind,
            total_size_bytes,
            bytes_read,
            truncated,
            text,
            metadata,
        })
    }
}

#[async_trait]
impl FilePreviewer for SafeFilePreviewer {
    async fn preview(&self, path: &Path) -> AtlasResult<FilePreview> {
        let this = self.clone();
        let target = path.to_path_buf();
        tokio::task::spawn_blocking(move || this.preview_sync(&target))
            .await
            .map_err(|e| AtlasError::Internal(format!("preview task failed: {e}")))?
    }
}

fn classify_preview(
    bytes: &[u8],
    ext: Option<&str>,
    truncated: bool,
) -> (PreviewKind, Option<Redacted<String>>, PreviewMetadata) {
    // 1. Safe image magic-byte inspection (never decodes pixel buffers)
    if let Some(meta) = detect_image_metadata(bytes) {
        return (PreviewKind::ImageMetadata, None, meta);
    }

    // 2. Safe audio magic-byte inspection (MP3/WAV/OGG/FLAC)
    if let Some(meta) = detect_audio_metadata(bytes, ext) {
        return (PreviewKind::AudioMetadata, None, meta);
    }

    // 3. Binary / NUL detection
    if bytes.contains(&0) {
        return (
            PreviewKind::Unsupported,
            None,
            PreviewMetadata {
                mime_hint: "application/octet-stream".to_owned(),
                width: None,
                height: None,
                has_id3_tag: None,
            },
        );
    }

    // 4. UTF-8 decoding (tolerating a split multibyte sequence only at the truncation edge)
    let decoded = match decode_utf8_preview(bytes, truncated) {
        Some(text) => text,
        None => {
            return (
                PreviewKind::Unsupported,
                None,
                PreviewMetadata {
                    mime_hint: "application/octet-stream".to_owned(),
                    width: None,
                    height: None,
                    has_id3_tag: None,
                },
            );
        }
    };

    let (kind, mime_hint) = match ext {
        Some("md" | "markdown") => (PreviewKind::Markdown, "text/markdown"),
        Some("json") => (PreviewKind::Json, "application/json"),
        Some("csv") => (PreviewKind::Csv, "text/csv"),
        _ => (PreviewKind::Text, "text/plain"),
    };

    (
        kind,
        Some(Redacted::new(decoded)),
        PreviewMetadata {
            mime_hint: mime_hint.to_owned(),
            width: None,
            height: None,
            has_id3_tag: None,
        },
    )
}

fn decode_utf8_preview(bytes: &[u8], truncated: bool) -> Option<String> {
    match std::str::from_utf8(bytes) {
        Ok(s) => Some(s.to_owned()),
        Err(err) => {
            if truncated && err.error_len().is_none() {
                // Truncated cleanly in the middle of a trailing multi-byte UTF-8 sequence.
                let valid_prefix = &bytes[..err.valid_up_to()];
                std::str::from_utf8(valid_prefix).ok().map(str::to_owned)
            } else {
                None
            }
        }
    }
}

fn detect_image_metadata(bytes: &[u8]) -> Option<PreviewMetadata> {
    // PNG: 8-byte signature + IHDR chunk (width at 16..20, height at 20..24 big-endian)
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        let (width, height) = if bytes.len() >= 24 && &bytes[12..16] == b"IHDR" {
            let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
            (Some(w), Some(h))
        } else {
            (None, None)
        };
        return Some(PreviewMetadata {
            mime_hint: "image/png".to_owned(),
            width,
            height,
            has_id3_tag: None,
        });
    }

    // JPEG: SOI marker FF D8 FF
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some(PreviewMetadata {
            mime_hint: "image/jpeg".to_owned(),
            width: None,
            height: None,
            has_id3_tag: None,
        });
    }

    // GIF87a / GIF89a: width u16 LE at 6..8, height u16 LE at 8..10
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        let (width, height) = if bytes.len() >= 10 {
            let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
            let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
            (Some(w), Some(h))
        } else {
            (None, None)
        };
        return Some(PreviewMetadata {
            mime_hint: "image/gif".to_owned(),
            width,
            height,
            has_id3_tag: None,
        });
    }

    // WebP: RIFF....WEBP
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(PreviewMetadata {
            mime_hint: "image/webp".to_owned(),
            width: None,
            height: None,
            has_id3_tag: None,
        });
    }

    // BMP: BM + DIB BITMAPINFOHEADER
    if bytes.len() >= 26 && &bytes[0..2] == b"BM" {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]).unsigned_abs();
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
        return Some(PreviewMetadata {
            mime_hint: "image/bmp".to_owned(),
            width: Some(w),
            height: Some(h),
            has_id3_tag: None,
        });
    }

    None
}

fn detect_audio_metadata(bytes: &[u8], ext: Option<&str>) -> Option<PreviewMetadata> {
    // MP3 with ID3v2 header
    if bytes.starts_with(b"ID3") {
        return Some(PreviewMetadata {
            mime_hint: "audio/mpeg".to_owned(),
            width: None,
            height: None,
            has_id3_tag: Some(true),
        });
    }

    // Raw MP3 frame sync header (FF FB / FF F3 / FF F2)
    if bytes.len() >= 2
        && bytes[0] == 0xFF
        && matches!(bytes[1], 0xFB | 0xF3 | 0xF2)
        && matches!(ext, Some("mp3") | None)
    {
        return Some(PreviewMetadata {
            mime_hint: "audio/mpeg".to_owned(),
            width: None,
            height: None,
            has_id3_tag: Some(false),
        });
    }

    // WAV: RIFF....WAVE
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return Some(PreviewMetadata {
            mime_hint: "audio/wav".to_owned(),
            width: None,
            height: None,
            has_id3_tag: None,
        });
    }

    // OGG
    if bytes.starts_with(b"OggS") {
        return Some(PreviewMetadata {
            mime_hint: "audio/ogg".to_owned(),
            width: None,
            height: None,
            has_id3_tag: None,
        });
    }

    // FLAC
    if bytes.starts_with(b"fLaC") {
        return Some(PreviewMetadata {
            mime_hint: "audio/flac".to_owned(),
            width: None,
            height: None,
            has_id3_tag: None,
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn classifies_text_markdown_json_csv_and_redacts_debug() {
        let dir = tempfile::tempdir().expect("tempdir");
        let md_path = dir.path().join("note.md");
        let json_path = dir.path().join("data.json");
        let csv_path = dir.path().join("vocab.csv");

        tokio::fs::write(&md_path, "# Secret Heading\nBody text")
            .await
            .expect("write md");
        tokio::fs::write(&json_path, r#"{"key":"value"}"#)
            .await
            .expect("write json");
        tokio::fs::write(&csv_path, "word,meaning\napple,사과\n")
            .await
            .expect("write csv");

        let previewer = SafeFilePreviewer::new().with_allowed_root(dir.path());

        let md = previewer.preview(&md_path).await.expect("md preview");
        assert_eq!(md.kind, PreviewKind::Markdown);
        assert!(!md.truncated);
        assert_eq!(
            md.text.as_ref().expect("text").expose(),
            "# Secret Heading\nBody text"
        );
        // Debug output must never leak sensitive file contents
        let debug_str = format!("{md:?}");
        assert!(!debug_str.contains("Secret Heading"));
        assert!(debug_str.contains("[REDACTED]"));

        let json = previewer.preview(&json_path).await.expect("json preview");
        assert_eq!(json.kind, PreviewKind::Json);

        let csv = previewer.preview(&csv_path).await.expect("csv preview");
        assert_eq!(csv.kind, PreviewKind::Csv);
    }

    #[tokio::test]
    async fn truncates_large_utf8_text_cleanly_at_character_boundary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("korean.txt");
        // Each Korean Hangul character is 3 UTF-8 bytes; 10 bytes truncates mid-character.
        tokio::fs::write(&path, "가나다라마바사")
            .await
            .expect("write korean");

        let previewer = SafeFilePreviewer::with_max_bytes(10)
            .expect("valid max bytes")
            .with_allowed_root(dir.path());

        let preview = previewer.preview(&path).await.expect("preview");
        assert_eq!(preview.kind, PreviewKind::Text);
        assert!(preview.truncated);
        assert_eq!(preview.bytes_read, 10);
        assert_eq!(preview.text.expect("utf8 prefix").expose(), "가나다");
    }

    #[tokio::test]
    async fn detects_png_mp3_and_binary_without_text_payload() {
        let dir = tempfile::tempdir().expect("tempdir");
        let png_path = dir.path().join("icon.png");
        let mp3_path = dir.path().join("click.mp3");
        let bin_path = dir.path().join("blob.bin");

        // Minimal PNG signature + IHDR with 320x240 dimensions
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(&13_u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&320_u32.to_be_bytes());
        png.extend_from_slice(&240_u32.to_be_bytes());
        tokio::fs::write(&png_path, &png).await.expect("write png");

        tokio::fs::write(&mp3_path, b"ID3\x03\x00\x00\x00\x00\x00\x00")
            .await
            .expect("write mp3");
        tokio::fs::write(&bin_path, b"\x00\x01\x02\xFFbinary")
            .await
            .expect("write bin");

        let previewer = SafeFilePreviewer::new().with_allowed_root(dir.path());

        let png_prev = previewer.preview(&png_path).await.expect("png");
        assert_eq!(png_prev.kind, PreviewKind::ImageMetadata);
        assert!(png_prev.text.is_none());
        assert_eq!(png_prev.metadata.width, Some(320));
        assert_eq!(png_prev.metadata.height, Some(240));

        let mp3_prev = previewer.preview(&mp3_path).await.expect("mp3");
        assert_eq!(mp3_prev.kind, PreviewKind::AudioMetadata);
        assert!(mp3_prev.text.is_none());
        assert_eq!(mp3_prev.metadata.has_id3_tag, Some(true));

        let bin_prev = previewer.preview(&bin_path).await.expect("bin");
        assert_eq!(bin_prev.kind, PreviewKind::Unsupported);
        assert!(bin_prev.text.is_none());
    }

    #[tokio::test]
    async fn rejects_missing_directory_and_outside_root_paths() {
        let root = tempfile::tempdir().expect("root");
        let outside = tempfile::tempdir().expect("outside");
        let outside_file = outside.path().join("secret.txt");
        tokio::fs::write(&outside_file, "outside")
            .await
            .expect("write outside");

        let previewer = SafeFilePreviewer::new().with_allowed_root(root.path());

        assert!(matches!(
            previewer.preview(&root.path().join("missing.txt")).await,
            Err(AtlasError::NotFound { .. })
        ));
        assert!(matches!(
            previewer.preview(root.path()).await,
            Err(AtlasError::Validation(_))
        ));
        assert!(matches!(
            previewer.preview(&outside_file).await,
            Err(AtlasError::PathViolation(_))
        ));
        assert!(matches!(
            SafeFilePreviewer::with_max_bytes(0),
            Err(AtlasError::Validation(_))
        ));
    }
}
