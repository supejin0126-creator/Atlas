//! Local filesystem explorer: directory listing, sorting, filtering, breadcrumbs,
//! bounded folder tree traversal, and property inspection (spec.md 7.2, 7.3, 17.1).

use std::cmp::Ordering;
use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use atlas_core::{normalize_lexical, validate_within_root, AtlasError, AtlasResult};

use crate::operations::compute_file_sha256_sync;
use crate::{DirectoryExplorer, FileEntry, FileFilter, FileProperties, SortField, SortOrder};

/// Maximum allowed depth for [`LocalFileExplorer::folder_tree`] to prevent unbounded recursion.
pub const MAX_FOLDER_TREE_DEPTH: usize = 32;

/// Single clickable segment in a directory breadcrumb trail (spec.md 7.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BreadcrumbItem {
    /// Human-readable segment label.
    pub label: String,
    /// Full path represented by this segment.
    pub path: PathBuf,
}

/// Hierarchical folder tree node returned by [`LocalFileExplorer::folder_tree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderTreeNode {
    /// Folder name.
    pub name: String,
    /// Folder path.
    pub path: PathBuf,
    /// Immediate child subdirectories (up to requested depth).
    pub children: Vec<FolderTreeNode>,
    /// True if subdirectories exist beyond the requested `max_depth`.
    pub has_more: bool,
}

/// Local filesystem explorer supporting optional root confinement (e.g. Android user-scoped dirs).
#[derive(Debug, Clone, Default)]
pub struct LocalFileExplorer {
    root: Option<PathBuf>,
}

impl LocalFileExplorer {
    /// Creates an unscoped explorer for desktop full-disk navigation.
    #[must_use]
    pub const fn new() -> Self {
        Self { root: None }
    }

    /// Creates a root-confined explorer enforcing [`validate_within_root`] on every operation.
    pub fn scoped(root: impl Into<PathBuf>) -> AtlasResult<Self> {
        let root = root.into();
        if root.as_os_str().is_empty() {
            return Err(AtlasError::Validation(
                "explorer root path must not be empty".to_owned(),
            ));
        }
        let normalized = normalize_lexical(&root)?;
        Ok(Self {
            root: Some(normalized),
        })
    }

    /// Returns the configured confinement root, if any.
    #[must_use]
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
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

    /// Computes breadcrumb segments for `path` (anchored at `root` when scoped).
    pub fn breadcrumbs(&self, path: &Path) -> AtlasResult<Vec<BreadcrumbItem>> {
        let resolved = self.resolve_path(path)?;

        if let Some(root) = &self.root {
            let anchor = self.resolve_path(root)?;
            let rel = resolved.strip_prefix(&anchor).map_err(|_| {
                AtlasError::PathViolation("path is outside explorer root".to_owned())
            })?;

            let root_label = anchor
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| anchor.display().to_string());

            let mut items = vec![BreadcrumbItem {
                label: root_label,
                path: anchor.clone(),
            }];
            let mut acc = anchor;
            for comp in rel.components() {
                if let Component::Normal(seg) = comp {
                    acc.push(seg);
                    items.push(BreadcrumbItem {
                        label: seg.to_string_lossy().into_owned(),
                        path: acc.clone(),
                    });
                }
            }
            return Ok(items);
        }

        let mut items = Vec::new();
        let mut acc = PathBuf::new();
        for comp in resolved.components() {
            match comp {
                Component::Prefix(prefix) => {
                    acc.push(prefix.as_os_str());
                }
                Component::RootDir => {
                    acc.push(comp.as_os_str());
                    items.push(BreadcrumbItem {
                        label: acc.display().to_string(),
                        path: acc.clone(),
                    });
                }
                Component::Normal(seg) => {
                    acc.push(seg);
                    items.push(BreadcrumbItem {
                        label: seg.to_string_lossy().into_owned(),
                        path: acc.clone(),
                    });
                }
                Component::CurDir | Component::ParentDir => {}
            }
        }
        Ok(items)
    }

    /// Builds a bounded folder tree starting at `root` (skipping symlinks to prevent cycles).
    pub async fn folder_tree(&self, root: &Path, max_depth: usize) -> AtlasResult<FolderTreeNode> {
        let clamped_depth = max_depth.min(MAX_FOLDER_TREE_DEPTH);
        let explorer = self.clone();
        let target = root.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let resolved = explorer.resolve_path(&target)?;
            let meta = map_fs_meta_err(&resolved, std::fs::symlink_metadata(&resolved))?;
            if !meta.is_dir() {
                return Err(AtlasError::Validation(
                    "folder_tree target must be a directory".to_owned(),
                ));
            }
            build_folder_tree_sync(&resolved, clamped_depth)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("folder_tree task failed: {e}")))?
    }

    /// Inspects file properties with optional streaming SHA-256 hash calculation.
    pub async fn inspect_properties_with_hash(
        &self,
        path: &Path,
        include_hash: bool,
    ) -> AtlasResult<FileProperties> {
        let explorer = self.clone();
        let target = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let resolved = explorer.resolve_path(&target)?;
            let meta = map_fs_meta_err(&resolved, std::fs::symlink_metadata(&resolved))?;
            let entry = metadata_to_file_entry(&resolved, &meta);
            let created_at = meta.created().ok().map(DateTime::<Utc>::from);
            let read_only = meta.permissions().readonly();
            let content_hash = if include_hash && meta.is_file() && !meta.file_type().is_symlink() {
                Some(compute_file_sha256_sync(&resolved)?)
            } else {
                None
            };
            Ok(FileProperties {
                entry,
                created_at,
                read_only,
                content_hash,
            })
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("inspect_properties task failed: {e}")))?
    }
}

#[async_trait]
impl DirectoryExplorer for LocalFileExplorer {
    async fn list_directory(
        &self,
        path: &Path,
        sort: SortField,
        order: SortOrder,
        filter: &FileFilter,
    ) -> AtlasResult<Vec<FileEntry>> {
        let explorer = self.clone();
        let target = path.to_path_buf();
        let filter = filter.clone();
        tokio::task::spawn_blocking(move || {
            let resolved = explorer.resolve_path(&target)?;
            let meta = map_fs_meta_err(&resolved, std::fs::symlink_metadata(&resolved))?;
            if !meta.is_dir() {
                return Err(AtlasError::Validation(
                    "list_directory target must be a directory".to_owned(),
                ));
            }

            let read_dir = std::fs::read_dir(&resolved).map_err(map_io_err_dir)?;
            let name_needle = filter.name_contains.as_deref().map(str::to_ascii_lowercase);
            let allowed_exts: Vec<String> = filter
                .extensions
                .iter()
                .map(|e| e.trim_start_matches('.').to_ascii_lowercase())
                .collect();

            let mut entries = Vec::new();
            for dir_entry_res in read_dir {
                let dir_entry = match dir_entry_res {
                    Ok(e) => e,
                    Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => continue,
                    Err(err) => return Err(AtlasError::io("reading directory entry", err)),
                };
                let entry_path = dir_entry.path();
                let entry_meta = match std::fs::symlink_metadata(&entry_path) {
                    Ok(m) => m,
                    Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => continue,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(err) => return Err(AtlasError::io("reading entry metadata", err)),
                };

                let file_entry = metadata_to_file_entry(&entry_path, &entry_meta);

                if !filter.include_hidden && is_hidden_entry(&file_entry.name, &entry_meta) {
                    continue;
                }
                if let Some(needle) = &name_needle {
                    if !file_entry.name.to_ascii_lowercase().contains(needle) {
                        continue;
                    }
                }
                if !allowed_exts.is_empty() {
                    let matches_ext = file_entry
                        .extension
                        .as_deref()
                        .is_some_and(|ext| allowed_exts.iter().any(|a| a == ext));
                    if !matches_ext {
                        continue;
                    }
                }

                entries.push(file_entry);
            }

            sort_entries(&mut entries, sort, order);
            Ok(entries)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("list_directory task failed: {e}")))?
    }

    async fn inspect_properties(&self, path: &Path) -> AtlasResult<FileProperties> {
        self.inspect_properties_with_hash(path, false).await
    }
}

fn build_folder_tree_sync(dir: &Path, remaining_depth: usize) -> AtlasResult<FolderTreeNode> {
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dir.display().to_string());

    let read_dir = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            return Ok(FolderTreeNode {
                name,
                path: dir.to_path_buf(),
                children: Vec::new(),
                has_more: false,
            });
        }
        Err(err) => return Err(AtlasError::io("reading folder tree directory", err)),
    };

    let mut subdirs = Vec::new();
    for item in read_dir {
        let Ok(entry) = item else { continue };
        let child_path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&child_path) else {
            continue;
        };
        // Skip symlinks to guarantee cycle-free traversal (spec.md 17.1).
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        subdirs.push(child_path);
    }
    subdirs.sort_by(|a, b| {
        a.file_name()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .cmp(
                &b.file_name()
                    .map(|s| s.to_string_lossy().to_ascii_lowercase()),
            )
    });

    if remaining_depth == 0 {
        return Ok(FolderTreeNode {
            name,
            path: dir.to_path_buf(),
            children: Vec::new(),
            has_more: !subdirs.is_empty(),
        });
    }

    let mut children = Vec::with_capacity(subdirs.len());
    for subdir in subdirs {
        children.push(build_folder_tree_sync(&subdir, remaining_depth - 1)?);
    }

    Ok(FolderTreeNode {
        name,
        path: dir.to_path_buf(),
        children,
        has_more: false,
    })
}

fn metadata_to_file_entry(path: &Path, meta: &std::fs::Metadata) -> FileEntry {
    let is_symlink = meta.file_type().is_symlink();
    let is_dir = meta.is_dir();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.display().to_string());
    let extension = if is_dir {
        None
    } else {
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
    };
    let size_bytes = if is_dir { 0 } else { meta.len() };
    let modified_at = meta.modified().ok().map(DateTime::<Utc>::from);

    FileEntry {
        id: None,
        path: path.to_path_buf(),
        name,
        is_dir,
        is_symlink,
        size_bytes,
        extension,
        modified_at,
    }
}

fn is_hidden_entry(name: &str, meta: &std::fs::Metadata) -> bool {
    if name.starts_with('.') {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if (meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN) != 0 {
            return true;
        }
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
    }
    false
}

fn sort_entries(entries: &mut [FileEntry], sort: SortField, order: SortOrder) {
    entries.sort_by(|a, b| {
        let primary = match sort {
            SortField::Name => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase()),
            SortField::Size => a.size_bytes.cmp(&b.size_bytes),
            SortField::ModifiedAt => a.modified_at.cmp(&b.modified_at),
            SortField::Extension => a.extension.cmp(&b.extension),
        };
        let ordered = match order {
            SortOrder::Ascending => primary,
            SortOrder::Descending => primary.reverse(),
        };
        if ordered == Ordering::Equal {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        } else {
            ordered
        }
    });
}

fn map_fs_meta_err(
    path: &Path,
    res: std::io::Result<std::fs::Metadata>,
) -> AtlasResult<std::fs::Metadata> {
    res.map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => AtlasError::NotFound {
            entity: "File".to_owned(),
            id: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "path".to_owned()),
        },
        std::io::ErrorKind::PermissionDenied => {
            AtlasError::PermissionDenied("access to filesystem path denied".to_owned())
        }
        _ => AtlasError::io("inspecting filesystem metadata", err),
    })
}

fn map_io_err_dir(err: std::io::Error) -> AtlasError {
    match err.kind() {
        std::io::ErrorKind::NotFound => AtlasError::NotFound {
            entity: "Directory".to_owned(),
            id: "path".to_owned(),
        },
        std::io::ErrorKind::PermissionDenied => {
            AtlasError::PermissionDenied("access to directory denied".to_owned())
        }
        _ => AtlasError::io("listing directory", err),
    }
}
