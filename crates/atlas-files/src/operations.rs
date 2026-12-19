//! Safe local filesystem operations: create, copy, move, rename, trash/restore,
//! permanent delete (consent-gated), streaming SHA-256 hashing, cancellable batch ops,
//! and duplicate file detection (spec.md 2.4, 7.3, 17.1, 19.2).

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use atlas_core::{normalize_lexical, validate_within_root, AtlasError, AtlasResult, ConsentToken};

use crate::{
    validate_file_name, BatchOperationProgress, ConflictPolicy, DuplicateGroup, FileOperations,
};

/// Required [`ConsentToken`] action string for [`FileOperations::delete_entry`].
pub const DELETE_CONSENT_ACTION: &str = "delete_file";

/// Required [`ConsentToken`] action string for [`LocalFileService::empty_trash`].
pub const EMPTY_TRASH_CONSENT_ACTION: &str = "empty_trash";

const HASH_BUFFER_BYTES: usize = 64 * 1024;
const MAX_RENAME_ATTEMPTS: usize = 10_000;

/// Metadata record persisted for each item placed in Atlas's cross-platform managed trash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashEntry {
    /// Unique trash item identifier used for restoration.
    pub id: Uuid,
    /// Original local path prior to trashing.
    pub original_path: PathBuf,
    /// Base filename of the trashed entry.
    pub file_name: String,
    /// Whether the trashed item was a directory.
    pub is_dir: bool,
    /// Total byte size at the time of trashing.
    pub size_bytes: u64,
    /// UTC timestamp when moved to trash.
    pub trashed_at: DateTime<Utc>,
}

/// Optional progress callback invoked during cancellable batch file operations.
pub type BatchProgressCallback = Arc<dyn Fn(BatchOperationProgress) + Send + Sync>;

/// Safe local filesystem service implementing [`FileOperations`], cross-platform managed
/// trash/recovery, cancellable batch operations, and duplicate discovery.
#[derive(Debug, Clone)]
pub struct LocalFileService {
    root: Option<PathBuf>,
    trash_dir: PathBuf,
}

impl LocalFileService {
    /// Creates an unscoped file service storing trashed items under `trash_dir`.
    #[must_use]
    pub fn new(trash_dir: impl Into<PathBuf>) -> Self {
        Self {
            root: None,
            trash_dir: trash_dir.into(),
        }
    }

    /// Creates a root-confined file service enforcing [`validate_within_root`] on all paths.
    pub fn scoped(root: impl Into<PathBuf>, trash_dir: impl Into<PathBuf>) -> AtlasResult<Self> {
        let root = root.into();
        let trash_dir = trash_dir.into();
        if root.as_os_str().is_empty() || trash_dir.as_os_str().is_empty() {
            return Err(AtlasError::Validation(
                "root and trash_dir must not be empty".to_owned(),
            ));
        }
        Ok(Self {
            root: Some(normalize_lexical(&root)?),
            trash_dir: normalize_lexical(&trash_dir)?,
        })
    }

    /// Returns the optional confinement root.
    #[must_use]
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// Returns the managed trash directory.
    #[must_use]
    pub fn trash_dir(&self) -> &Path {
        &self.trash_dir
    }

    /// Resolves and validates `path` against the optional confinement root.
    pub fn resolve_path(&self, path: &Path) -> AtlasResult<PathBuf> {
        if path.as_os_str().is_empty() {
            return Err(AtlasError::Validation("path must not be empty".to_owned()));
        }
        if path.to_string_lossy().contains('\0') {
            return Err(AtlasError::PathViolation(
                "path must not contain NUL bytes".to_owned(),
            ));
        }
        if let Some(root) = &self.root {
            validate_within_root(root, path)
        } else {
            normalize_lexical(path)
        }
    }

    /// Lists all recoverable items currently stored in Atlas's managed trash.
    pub async fn list_trash(&self) -> AtlasResult<Vec<TrashEntry>> {
        let trash_dir = self.trash_dir.clone();
        tokio::task::spawn_blocking(move || {
            if !trash_dir.exists() {
                return Ok(Vec::new());
            }
            let mut entries = Vec::new();
            for item in fs::read_dir(&trash_dir)
                .map_err(|e| AtlasError::io("reading trash directory", e))?
            {
                let Ok(dir_entry) = item else { continue };
                let meta_path = dir_entry.path().join("meta.json");
                if !meta_path.is_file() {
                    continue;
                }
                let bytes = fs::read(&meta_path)
                    .map_err(|e| AtlasError::io("reading trash item metadata", e))?;
                let parsed: TrashEntry = serde_json::from_slice(&bytes).map_err(|e| {
                    AtlasError::Storage(format!("corrupt trash metadata JSON: {e}"))
                })?;
                entries.push(parsed);
            }
            entries.sort_by_key(|a| std::cmp::Reverse(a.trashed_at));
            Ok(entries)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("list_trash task failed: {e}")))?
    }

    /// Restores a trashed item back to its original path (respecting `conflict`).
    pub async fn restore_from_trash(
        &self,
        trash_id: Uuid,
        conflict: ConflictPolicy,
    ) -> AtlasResult<PathBuf> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            let bucket = this.trash_dir.join(trash_id.to_string());
            let meta_path = bucket.join("meta.json");
            let payload_path = bucket.join("payload");
            if !meta_path.is_file() || fs::symlink_metadata(&payload_path).is_err() {
                return Err(AtlasError::NotFound {
                    entity: "TrashEntry".to_owned(),
                    id: trash_id.to_string(),
                });
            }

            let bytes =
                fs::read(&meta_path).map_err(|e| AtlasError::io("reading trash metadata", e))?;
            let entry: TrashEntry = serde_json::from_slice(&bytes)
                .map_err(|e| AtlasError::Storage(format!("corrupt trash metadata: {e}")))?;

            let dest = this.resolve_path(&entry.original_path)?;
            if let Some(parent) = dest.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)
                        .map_err(|e| AtlasError::io("creating restore parent directory", e))?;
                }
            }

            let restored_path = move_entry_sync(&payload_path, &dest, conflict)?;
            // Clean up trash bucket after successful restoration (unless Skip left payload).
            if fs::symlink_metadata(&payload_path).is_err() {
                let _ = fs::remove_dir_all(&bucket);
            }
            tracing::info!(trash_id = %trash_id, "restored entry from Atlas trash");
            Ok(restored_path)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("restore_from_trash task failed: {e}")))?
    }

    /// Permanently empties Atlas's managed trash; requires explicit [`ConsentToken`].
    pub async fn empty_trash(&self, consent: &ConsentToken) -> AtlasResult<u64> {
        consent.require_confirmed(EMPTY_TRASH_CONSENT_ACTION)?;
        let trash_dir = self.trash_dir.clone();
        tokio::task::spawn_blocking(move || {
            if !trash_dir.exists() {
                return Ok(0);
            }
            let mut removed: u64 = 0;
            for item in fs::read_dir(&trash_dir)
                .map_err(|e| AtlasError::io("reading trash directory", e))?
            {
                let entry = item.map_err(|e| AtlasError::io("reading trash bucket", e))?;
                let path = entry.path();
                if path.is_dir() {
                    fs::remove_dir_all(&path)
                        .map_err(|e| AtlasError::io("removing trash bucket", e))?;
                } else {
                    fs::remove_file(&path)
                        .map_err(|e| AtlasError::io("removing stray trash file", e))?;
                }
                removed += 1;
            }
            tracing::info!(removed_items = removed, "emptied Atlas trash");
            Ok(removed)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("empty_trash task failed: {e}")))?
    }

    /// Copies multiple entries into `destination_dir` with progress reporting and cancellation.
    pub async fn batch_copy(
        &self,
        sources: &[PathBuf],
        destination_dir: &Path,
        conflict: ConflictPolicy,
        cancel: CancellationToken,
        on_progress: Option<BatchProgressCallback>,
    ) -> AtlasResult<BatchOperationProgress> {
        self.batch_transfer(
            sources,
            destination_dir,
            conflict,
            false,
            cancel,
            on_progress,
        )
        .await
    }

    /// Moves multiple entries into `destination_dir` with progress reporting and cancellation.
    pub async fn batch_move(
        &self,
        sources: &[PathBuf],
        destination_dir: &Path,
        conflict: ConflictPolicy,
        cancel: CancellationToken,
        on_progress: Option<BatchProgressCallback>,
    ) -> AtlasResult<BatchOperationProgress> {
        self.batch_transfer(
            sources,
            destination_dir,
            conflict,
            true,
            cancel,
            on_progress,
        )
        .await
    }

    async fn batch_transfer(
        &self,
        sources: &[PathBuf],
        destination_dir: &Path,
        conflict: ConflictPolicy,
        is_move: bool,
        cancel: CancellationToken,
        on_progress: Option<BatchProgressCallback>,
    ) -> AtlasResult<BatchOperationProgress> {
        let this = self.clone();
        let sources = sources.to_vec();
        let dest_dir = destination_dir.to_path_buf();

        tokio::task::spawn_blocking(move || {
            let resolved_dest_dir = this.resolve_path(&dest_dir)?;
            if !resolved_dest_dir.is_dir() {
                return Err(AtlasError::Validation(
                    "batch destination must be an existing directory".to_owned(),
                ));
            }

            let mut progress = BatchOperationProgress {
                total_items: sources.len() as u64,
                completed_items: 0,
                bytes_processed: 0,
            };

            for src in &sources {
                if cancel.is_cancelled() {
                    return Err(AtlasError::Cancelled(
                        "batch file operation cancelled".to_owned(),
                    ));
                }
                let resolved_src = this.resolve_path(src)?;
                let file_name = resolved_src.file_name().ok_or_else(|| {
                    AtlasError::Validation("source path has no file name".to_owned())
                })?;
                let target = this.resolve_path(&resolved_dest_dir.join(file_name))?;
                let item_bytes = compute_entry_size_sync(&resolved_src).unwrap_or(0);

                if is_move {
                    move_entry_sync(&resolved_src, &target, conflict)?;
                } else {
                    copy_entry_sync(&resolved_src, &target, conflict)?;
                }

                progress.completed_items += 1;
                progress.bytes_processed = progress.bytes_processed.saturating_add(item_bytes);
                if let Some(cb) = &on_progress {
                    cb(progress.clone());
                }
            }

            Ok(progress)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("batch file transfer task failed: {e}")))?
    }

    /// Discovers duplicate files under `root` by size-bucketing followed by streaming SHA-256.
    ///
    /// Skips symlinks to prevent traversal cycles and supports cooperative cancellation.
    pub async fn find_duplicates(
        &self,
        root: &Path,
        cancel: CancellationToken,
    ) -> AtlasResult<Vec<DuplicateGroup>> {
        let this = self.clone();
        let target = root.to_path_buf();

        tokio::task::spawn_blocking(move || {
            let resolved_root = this.resolve_path(&target)?;
            let meta = map_fs_err(&resolved_root, fs::symlink_metadata(&resolved_root))?;
            if !meta.is_dir() {
                return Err(AtlasError::Validation(
                    "find_duplicates target must be a directory".to_owned(),
                ));
            }

            // Stage 1: bucket regular files by byte size.
            let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
            let mut stack = vec![resolved_root];
            while let Some(dir) = stack.pop() {
                if cancel.is_cancelled() {
                    return Err(AtlasError::Cancelled("duplicate scan cancelled".to_owned()));
                }
                let read_dir = match fs::read_dir(&dir) {
                    Ok(rd) => rd,
                    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => continue,
                    Err(e) => return Err(AtlasError::io("scanning directory for duplicates", e)),
                };
                for entry_res in read_dir {
                    let Ok(entry) = entry_res else { continue };
                    let p = entry.path();
                    let Ok(m) = fs::symlink_metadata(&p) else {
                        continue;
                    };
                    if m.file_type().is_symlink() {
                        continue;
                    }
                    if m.is_dir() {
                        stack.push(p);
                    } else if m.is_file() {
                        by_size.entry(m.len()).or_default().push(p);
                    }
                }
            }

            // Stage 2: hash only size buckets containing >= 2 candidate files.
            let mut groups = Vec::new();
            for (size_bytes, paths) in by_size {
                if paths.len() < 2 {
                    continue;
                }
                let mut by_hash: HashMap<String, Vec<PathBuf>> = HashMap::new();
                for path in paths {
                    if cancel.is_cancelled() {
                        return Err(AtlasError::Cancelled("duplicate scan cancelled".to_owned()));
                    }
                    let hash = compute_file_sha256_sync(&path)?;
                    by_hash.entry(hash).or_default().push(path);
                }
                for (content_hash, mut dup_paths) in by_hash {
                    if dup_paths.len() >= 2 {
                        dup_paths.sort();
                        groups.push(DuplicateGroup {
                            content_hash,
                            size_bytes,
                            paths: dup_paths,
                        });
                    }
                }
            }

            groups.sort_by(|a, b| {
                b.size_bytes
                    .cmp(&a.size_bytes)
                    .then_with(|| a.content_hash.cmp(&b.content_hash))
            });
            Ok(groups)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("find_duplicates task failed: {e}")))?
    }

    /// Copies a file or directory and returns `(final_path, skipped)` atomically from the
    /// underlying conflict-resolution decision (eliminating caller-side `try_exists` TOCTOU).
    pub async fn copy_entry_outcome(
        &self,
        source: &Path,
        destination: &Path,
        conflict: ConflictPolicy,
    ) -> AtlasResult<(PathBuf, bool)> {
        let this = self.clone();
        let src = source.to_path_buf();
        let dst = destination.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let resolved_src = this.resolve_path(&src)?;
            let resolved_dst = this.resolve_path(&dst)?;
            copy_entry_sync_outcome(&resolved_src, &resolved_dst, conflict)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("copy_entry task failed: {e}")))?
    }

    /// Moves a file or directory and returns `(final_path, skipped)` atomically from the
    /// underlying conflict-resolution decision (eliminating caller-side `try_exists` TOCTOU).
    pub async fn move_entry_outcome(
        &self,
        source: &Path,
        destination: &Path,
        conflict: ConflictPolicy,
    ) -> AtlasResult<(PathBuf, bool)> {
        let this = self.clone();
        let src = source.to_path_buf();
        let dst = destination.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let resolved_src = this.resolve_path(&src)?;
            let resolved_dst = this.resolve_path(&dst)?;
            move_entry_sync_outcome(&resolved_src, &resolved_dst, conflict)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("move_entry task failed: {e}")))?
    }
}

#[async_trait]
impl FileOperations for LocalFileService {
    async fn create_directory(&self, path: &Path) -> AtlasResult<()> {
        let this = self.clone();
        let target = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let resolved = this.resolve_path(&target)?;
            fs::create_dir_all(&resolved).map_err(|e| map_write_err("creating directory", e))?;
            Ok(())
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("create_directory task failed: {e}")))?
    }

    async fn copy_entry(
        &self,
        source: &Path,
        destination: &Path,
        conflict: ConflictPolicy,
    ) -> AtlasResult<PathBuf> {
        let this = self.clone();
        let src = source.to_path_buf();
        let dst = destination.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let resolved_src = this.resolve_path(&src)?;
            let resolved_dst = this.resolve_path(&dst)?;
            copy_entry_sync(&resolved_src, &resolved_dst, conflict)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("copy_entry task failed: {e}")))?
    }

    async fn move_entry(
        &self,
        source: &Path,
        destination: &Path,
        conflict: ConflictPolicy,
    ) -> AtlasResult<PathBuf> {
        let this = self.clone();
        let src = source.to_path_buf();
        let dst = destination.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let resolved_src = this.resolve_path(&src)?;
            let resolved_dst = this.resolve_path(&dst)?;
            move_entry_sync(&resolved_src, &resolved_dst, conflict)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("move_entry task failed: {e}")))?
    }

    async fn rename_entry(&self, source: &Path, new_name: &str) -> AtlasResult<PathBuf> {
        validate_file_name(new_name)?;
        let this = self.clone();
        let src = source.to_path_buf();
        let new_name = new_name.to_owned();
        tokio::task::spawn_blocking(move || {
            let resolved_src = this.resolve_path(&src)?;
            let _ = map_fs_err(&resolved_src, fs::symlink_metadata(&resolved_src))?;
            let parent = resolved_src.parent().ok_or_else(|| {
                AtlasError::Validation("cannot rename filesystem root".to_owned())
            })?;
            let target = this.resolve_path(&parent.join(&new_name))?;
            if resolved_src == target {
                return Ok(target);
            }
            let is_windows_case_only_rename = {
                #[cfg(windows)]
                {
                    resolved_src.parent() == target.parent()
                        && resolved_src
                            .file_name()
                            .map(|n| n.to_string_lossy().to_ascii_lowercase())
                            == target
                                .file_name()
                                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                }
                #[cfg(not(windows))]
                {
                    false
                }
            };
            if !is_windows_case_only_rename && fs::symlink_metadata(&target).is_ok() {
                return Err(AtlasError::AlreadyExists {
                    entity: "File".to_owned(),
                    id: new_name,
                });
            }
            fs::rename(&resolved_src, &target)
                .map_err(|e| map_write_err("renaming filesystem entry", e))?;
            Ok(target)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("rename_entry task failed: {e}")))?
    }

    async fn delete_entry(
        &self,
        path: &Path,
        use_trash: bool,
        consent: &ConsentToken,
    ) -> AtlasResult<()> {
        consent.require_confirmed(DELETE_CONSENT_ACTION)?;
        let this = self.clone();
        let target = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let resolved = this.resolve_path(&target)?;
            if let Some(root) = &this.root {
                let canon_root = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
                let canon_target = fs::canonicalize(&resolved).unwrap_or_else(|_| resolved.clone());
                if canon_target == canon_root {
                    return Err(AtlasError::PathViolation(
                        "refusing to delete configured root directory".to_owned(),
                    ));
                }
            }

            let meta = map_fs_err(&resolved, fs::symlink_metadata(&resolved))?;

            if use_trash {
                let trash_id = Uuid::new_v4();
                let bucket = this.trash_dir.join(trash_id.to_string());
                fs::create_dir_all(&bucket)
                    .map_err(|e| map_write_err("creating trash bucket", e))?;

                let file_name = resolved
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "item".to_owned());
                let size_bytes = compute_entry_size_sync(&resolved).unwrap_or(0);
                let entry = TrashEntry {
                    id: trash_id,
                    original_path: resolved.clone(),
                    file_name,
                    is_dir: meta.is_dir(),
                    size_bytes,
                    trashed_at: Utc::now(),
                };

                let payload_dest = bucket.join("payload");
                if let Err(err) = move_entry_sync(&resolved, &payload_dest, ConflictPolicy::Fail) {
                    let _ = fs::remove_dir_all(&bucket);
                    return Err(err);
                }

                let meta_bytes = serde_json::to_vec_pretty(&entry).map_err(|e| {
                    AtlasError::Internal(format!("failed to serialize trash metadata: {e}"))
                })?;
                if let Err(err) = fs::write(bucket.join("meta.json"), meta_bytes) {
                    // Roll back payload back to original location on metadata write failure.
                    let _ = move_entry_sync(&payload_dest, &resolved, ConflictPolicy::Overwrite);
                    let _ = fs::remove_dir_all(&bucket);
                    return Err(AtlasError::io("writing trash metadata", err));
                }
                tracing::info!(trash_id = %trash_id, is_dir = entry.is_dir, "moved entry to Atlas trash");
                Ok(())
            } else {
                remove_entry_sync(&resolved, &meta)?;
                tracing::info!(is_dir = meta.is_dir(), "permanently deleted filesystem entry");
                Ok(())
            }
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("delete_entry task failed: {e}")))?
    }

    async fn compute_hash(&self, path: &Path) -> AtlasResult<String> {
        let this = self.clone();
        let target = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let resolved = this.resolve_path(&target)?;
            compute_file_sha256_sync(&resolved)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("compute_hash task failed: {e}")))?
    }
}

/// Computes a lowercase hex SHA-256 digest of a regular file using bounded streaming reads.
pub(crate) fn compute_file_sha256_sync(path: &Path) -> AtlasResult<String> {
    let meta = map_fs_err(path, fs::symlink_metadata(path))?;
    if !meta.is_file() {
        return Err(AtlasError::Validation(
            "compute_hash requires a regular file".to_owned(),
        ));
    }
    let file = File::open(path).map_err(|e| map_write_err("opening file for hashing", e))?;
    let mut reader = BufReader::with_capacity(HASH_BUFFER_BYTES, file);
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; HASH_BUFFER_BYTES];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| AtlasError::io("reading file bytes for hashing", e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(bytes_to_hex(&digest))
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn guard_not_self_or_descendant(source: &Path, destination: &Path) -> AtlasResult<()> {
    let norm_src = fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf());
    let norm_dst = canonicalize_with_tail(destination);

    if norm_dst == norm_src {
        return Err(AtlasError::Validation(
            "source and destination refer to the same path".to_owned(),
        ));
    }
    if norm_dst.starts_with(&norm_src) {
        return Err(AtlasError::Validation(
            "cannot copy or move a directory into itself or its descendant".to_owned(),
        ));
    }
    Ok(())
}

fn canonicalize_with_tail(path: &Path) -> PathBuf {
    let mut existing = path;
    let mut tail = Vec::new();
    while fs::symlink_metadata(existing).is_err() {
        if let Some(name) = existing.file_name() {
            tail.push(name.to_os_string());
        } else {
            break;
        }
        match existing.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => existing = parent,
            _ => break,
        }
    }
    let mut base = fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf());
    for part in tail.into_iter().rev() {
        base.push(part);
    }
    base
}

enum ResolvedDestination {
    Skip(PathBuf),
    Write(PathBuf),
}

fn resolve_conflict(
    destination: &Path,
    conflict: ConflictPolicy,
) -> AtlasResult<ResolvedDestination> {
    if fs::symlink_metadata(destination).is_err() {
        return Ok(ResolvedDestination::Write(destination.to_path_buf()));
    }

    match conflict {
        ConflictPolicy::Fail => Err(AtlasError::AlreadyExists {
            entity: "File".to_owned(),
            id: destination
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "destination".to_owned()),
        }),
        ConflictPolicy::Skip => Ok(ResolvedDestination::Skip(destination.to_path_buf())),
        ConflictPolicy::Overwrite => Ok(ResolvedDestination::Write(destination.to_path_buf())),
        ConflictPolicy::Rename => {
            let renamed = generate_non_colliding_name(destination)?;
            Ok(ResolvedDestination::Write(renamed))
        }
    }
}

fn generate_non_colliding_name(destination: &Path) -> AtlasResult<PathBuf> {
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = destination
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "item".to_owned());
    let ext = destination
        .extension()
        .map(|e| e.to_string_lossy().into_owned());

    for n in 1..=MAX_RENAME_ATTEMPTS {
        let candidate_name = match &ext {
            Some(ext_str) => format!("{stem} ({n}).{ext_str}"),
            None => format!("{stem} ({n})"),
        };
        let candidate = parent.join(candidate_name);
        if fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
    Err(AtlasError::ResourceLimitExceeded(
        "could not find a unique filename after maximum rename attempts".to_owned(),
    ))
}

fn copy_entry_sync(
    source: &Path,
    destination: &Path,
    conflict: ConflictPolicy,
) -> AtlasResult<PathBuf> {
    copy_entry_sync_outcome(source, destination, conflict).map(|(path, _)| path)
}

fn copy_entry_sync_outcome(
    source: &Path,
    destination: &Path,
    conflict: ConflictPolicy,
) -> AtlasResult<(PathBuf, bool)> {
    let src_meta = map_fs_err(source, fs::symlink_metadata(source))?;
    if src_meta.file_type().is_symlink() {
        return Err(AtlasError::PathViolation(
            "copying symbolic links directly is forbidden for traversal safety".to_owned(),
        ));
    }

    guard_not_self_or_descendant(source, destination)?;

    let target = match resolve_conflict(destination, conflict)? {
        ResolvedDestination::Skip(existing) => return Ok((existing, true)),
        ResolvedDestination::Write(path) => path,
    };

    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| map_write_err("creating destination parent directory", e))?;
        }
    }

    let displaced = prepare_overwrite_displace(&target, &src_meta, conflict)?;

    let op_result = if src_meta.is_dir() {
        copy_dir_recursive_sync(source, &target)
    } else {
        fs::copy(source, &target)
            .map(|_| ())
            .map_err(|e| map_write_err("copying file", e))
    };

    match op_result {
        Ok(()) => {
            if let Some(backup) = displaced {
                if let Ok(meta) = fs::symlink_metadata(&backup) {
                    let _ = remove_entry_sync(&backup, &meta);
                }
            }
            Ok((target, false))
        }
        Err(err) => {
            if let Some(backup) = displaced {
                if let Ok(meta) = fs::symlink_metadata(&target) {
                    let _ = remove_entry_sync(&target, &meta);
                }
                let _ = fs::rename(&backup, &target);
            }
            Err(err)
        }
    }
}

fn copy_dir_recursive_sync(source: &Path, target: &Path) -> AtlasResult<()> {
    fs::create_dir_all(target)
        .map_err(|e| map_write_err("creating target directory during recursive copy", e))?;

    for item in fs::read_dir(source).map_err(|e| map_write_err("reading source directory", e))? {
        let entry = item.map_err(|e| AtlasError::io("iterating source directory", e))?;
        let child_src = entry.path();
        let child_meta = fs::symlink_metadata(&child_src)
            .map_err(|e| AtlasError::io("reading child metadata during copy", e))?;
        // Skip symlinks during recursive copy to prevent infinite cycles or root escapes.
        if child_meta.file_type().is_symlink() {
            continue;
        }
        let child_dst = target.join(entry.file_name());
        if child_meta.is_dir() {
            copy_dir_recursive_sync(&child_src, &child_dst)?;
        } else {
            fs::copy(&child_src, &child_dst)
                .map_err(|e| map_write_err("copying file inside directory", e))?;
        }
    }
    Ok(())
}

fn move_entry_sync(
    source: &Path,
    destination: &Path,
    conflict: ConflictPolicy,
) -> AtlasResult<PathBuf> {
    move_entry_sync_outcome(source, destination, conflict).map(|(path, _)| path)
}

fn move_entry_sync_outcome(
    source: &Path,
    destination: &Path,
    conflict: ConflictPolicy,
) -> AtlasResult<(PathBuf, bool)> {
    let src_meta = map_fs_err(source, fs::symlink_metadata(source))?;
    if src_meta.file_type().is_symlink() {
        return Err(AtlasError::PathViolation(
            "moving symbolic links directly is forbidden for traversal safety".to_owned(),
        ));
    }

    guard_not_self_or_descendant(source, destination)?;

    let target = match resolve_conflict(destination, conflict)? {
        ResolvedDestination::Skip(existing) => return Ok((existing, true)),
        ResolvedDestination::Write(path) => path,
    };

    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| map_write_err("creating destination parent directory", e))?;
        }
    }

    let displaced = prepare_overwrite_displace(&target, &src_meta, conflict)?;

    // Try fast atomic rename first; fall back to copy + remove on cross-device moves.
    let op_result: AtlasResult<()> = match fs::rename(source, &target) {
        Ok(()) => Ok(()),
        Err(_) => {
            let copy_res = if src_meta.is_dir() {
                copy_dir_recursive_sync(source, &target)
            } else {
                fs::copy(source, &target)
                    .map(|_| ())
                    .map_err(|e| map_write_err("copying entry during cross-device move", e))
            };
            match copy_res {
                Ok(()) => remove_entry_sync(source, &src_meta),
                Err(err) => Err(err),
            }
        }
    };

    match op_result {
        Ok(()) => {
            if let Some(backup) = displaced {
                if let Ok(meta) = fs::symlink_metadata(&backup) {
                    let _ = remove_entry_sync(&backup, &meta);
                }
            }
            Ok((target, false))
        }
        Err(err) => {
            if let Some(backup) = displaced {
                if let Ok(meta) = fs::symlink_metadata(&target) {
                    let _ = remove_entry_sync(&target, &meta);
                }
                let _ = fs::rename(&backup, &target);
            }
            Err(err)
        }
    }
}

fn prepare_overwrite_displace(
    target: &Path,
    src_meta: &fs::Metadata,
    conflict: ConflictPolicy,
) -> AtlasResult<Option<PathBuf>> {
    if conflict != ConflictPolicy::Overwrite {
        return Ok(None);
    }
    let Ok(existing_meta) = fs::symlink_metadata(target) else {
        return Ok(None);
    };
    if existing_meta.is_dir() != src_meta.is_dir() {
        return Err(AtlasError::Validation(
            "cannot overwrite a directory with a file or a file with a directory".to_owned(),
        ));
    }
    Ok(Some(displace_existing_target(target)?))
}

fn displace_existing_target(target: &Path) -> AtlasResult<PathBuf> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let backup = parent.join(format!(".atlas-overwrite-bak-{}", Uuid::new_v4()));
    fs::rename(target, &backup)
        .map_err(|e| map_write_err("staging existing target before overwrite", e))?;
    Ok(backup)
}

fn remove_entry_sync(path: &Path, meta: &fs::Metadata) -> AtlasResult<()> {
    if meta.file_type().is_symlink() || meta.is_file() {
        fs::remove_file(path).map_err(|e| map_write_err("removing file", e))
    } else if meta.is_dir() {
        fs::remove_dir_all(path).map_err(|e| map_write_err("removing directory", e))
    } else {
        fs::remove_file(path).map_err(|e| map_write_err("removing entry", e))
    }
}

fn compute_entry_size_sync(path: &Path) -> AtlasResult<u64> {
    let meta = fs::symlink_metadata(path).map_err(|e| AtlasError::io("reading entry size", e))?;
    if meta.file_type().is_symlink() {
        return Ok(0);
    }
    if meta.is_file() {
        return Ok(meta.len());
    }
    if !meta.is_dir() {
        return Ok(0);
    }
    let mut total: u64 = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for item in rd.flatten() {
            let p = item.path();
            let Ok(m) = fs::symlink_metadata(&p) else {
                continue;
            };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                stack.push(p);
            } else if m.is_file() {
                total = total.saturating_add(m.len());
            }
        }
    }
    Ok(total)
}

fn map_fs_err(path: &Path, res: std::io::Result<fs::Metadata>) -> AtlasResult<fs::Metadata> {
    res.map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => AtlasError::NotFound {
            entity: "File".to_owned(),
            id: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "path".to_owned()),
        },
        std::io::ErrorKind::PermissionDenied => {
            AtlasError::PermissionDenied("filesystem access denied".to_owned())
        }
        _ => AtlasError::io("inspecting filesystem entry", err),
    })
}

fn map_write_err(context: &str, err: std::io::Error) -> AtlasError {
    match err.kind() {
        std::io::ErrorKind::PermissionDenied => {
            AtlasError::PermissionDenied(format!("permission denied while {context}"))
        }
        std::io::ErrorKind::NotFound => AtlasError::NotFound {
            entity: "File".to_owned(),
            id: context.to_owned(),
        },
        _ => AtlasError::io(context, err),
    }
}
