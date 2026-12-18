//! Local favorites / bookmarks management for Atlas Files (spec.md Section 7.3).
//!
//! Provides:
//! - [`FavoritesStore`] async repository contract
//! - [`InMemoryFavoritesStore`] for fast in-memory/test usage
//! - [`JsonFileFavoritesStore`] for atomic, crash-safe local JSON persistence

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use tokio::sync::{Mutex, RwLock};

use atlas_core::{normalize_lexical, validate_within_root, AtlasError, AtlasResult};

use crate::FavoriteEntry;

/// Asynchronous contract for managing bookmarked local files and directories.
#[async_trait]
pub trait FavoritesStore: Send + Sync {
    /// Adds a favorite bookmark after validating label, path, and duplicate prevention.
    async fn add_favorite(&self, label: &str, path: &Path) -> AtlasResult<FavoriteEntry>;

    /// Removes a favorite bookmark by path, returning `true` if a matching entry was removed.
    async fn remove_favorite(&self, path: &Path) -> AtlasResult<bool>;

    /// Lists all favorites ordered by insertion time ascending.
    async fn list_favorites(&self) -> AtlasResult<Vec<FavoriteEntry>>;

    /// Returns `true` if `path` is currently bookmarked.
    async fn contains_favorite(&self, path: &Path) -> AtlasResult<bool>;

    /// Updates the display label of an existing favorite bookmark.
    async fn rename_favorite(&self, path: &Path, new_label: &str) -> AtlasResult<FavoriteEntry>;
}

fn validate_label(label: &str) -> AtlasResult<String> {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return Err(AtlasError::Validation(
            "favorite label must not be empty".to_owned(),
        ));
    }
    if trimmed.contains('\0') {
        return Err(AtlasError::Validation(
            "favorite label must not contain NUL bytes".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

fn normalize_favorite_path(path: &Path, allowed_root: Option<&Path>) -> AtlasResult<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(AtlasError::Validation(
            "favorite path must not be empty".to_owned(),
        ));
    }
    match allowed_root {
        Some(root) => validate_within_root(root, path),
        None => normalize_lexical(path),
    }
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Thread-safe in-memory [`FavoritesStore`] implementation.
#[derive(Debug, Clone, Default)]
pub struct InMemoryFavoritesStore {
    entries: Arc<RwLock<Vec<FavoriteEntry>>>,
    allowed_root: Option<PathBuf>,
}

impl InMemoryFavoritesStore {
    /// Creates an empty in-memory favorites store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Restricts bookmarked paths to reside within `root`.
    #[must_use]
    pub fn with_allowed_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.allowed_root = Some(root.into());
        self
    }
}

#[async_trait]
impl FavoritesStore for InMemoryFavoritesStore {
    async fn add_favorite(&self, label: &str, path: &Path) -> AtlasResult<FavoriteEntry> {
        let label = validate_label(label)?;
        let root = self.allowed_root.clone();
        let target = path.to_path_buf();
        let normalized =
            tokio::task::spawn_blocking(move || normalize_favorite_path(&target, root.as_deref()))
                .await
                .map_err(|e| {
                    AtlasError::Internal(format!("favorite path validation task failed: {e}"))
                })??;

        let mut guard = self.entries.write().await;
        if guard.iter().any(|e| paths_match(&e.path, &normalized)) {
            return Err(AtlasError::AlreadyExists {
                entity: "Favorite".to_owned(),
                id: normalized.display().to_string(),
            });
        }

        let entry = FavoriteEntry {
            label,
            path: normalized,
            added_at: Utc::now(),
        };
        guard.push(entry.clone());
        Ok(entry)
    }

    async fn remove_favorite(&self, path: &Path) -> AtlasResult<bool> {
        let root = self.allowed_root.clone();
        let target = path.to_path_buf();
        let normalized =
            tokio::task::spawn_blocking(move || normalize_favorite_path(&target, root.as_deref()))
                .await
                .map_err(|e| {
                    AtlasError::Internal(format!("favorite path validation task failed: {e}"))
                })??;

        let mut guard = self.entries.write().await;
        let before = guard.len();
        guard.retain(|e| !paths_match(&e.path, &normalized));
        Ok(guard.len() < before)
    }

    async fn list_favorites(&self) -> AtlasResult<Vec<FavoriteEntry>> {
        let guard = self.entries.read().await;
        Ok(guard.clone())
    }

    async fn contains_favorite(&self, path: &Path) -> AtlasResult<bool> {
        let root = self.allowed_root.clone();
        let target = path.to_path_buf();
        let normalized =
            tokio::task::spawn_blocking(move || normalize_favorite_path(&target, root.as_deref()))
                .await
                .map_err(|e| {
                    AtlasError::Internal(format!("favorite path validation task failed: {e}"))
                })??;

        let guard = self.entries.read().await;
        Ok(guard.iter().any(|e| paths_match(&e.path, &normalized)))
    }

    async fn rename_favorite(&self, path: &Path, new_label: &str) -> AtlasResult<FavoriteEntry> {
        let label = validate_label(new_label)?;
        let root = self.allowed_root.clone();
        let target = path.to_path_buf();
        let normalized =
            tokio::task::spawn_blocking(move || normalize_favorite_path(&target, root.as_deref()))
                .await
                .map_err(|e| {
                    AtlasError::Internal(format!("favorite path validation task failed: {e}"))
                })??;

        let mut guard = self.entries.write().await;
        let entry = guard
            .iter_mut()
            .find(|e| paths_match(&e.path, &normalized))
            .ok_or_else(|| AtlasError::NotFound {
                entity: "Favorite".to_owned(),
                id: normalized.display().to_string(),
            })?;
        entry.label = label;
        Ok(entry.clone())
    }
}

/// Local-First JSON file-backed [`FavoritesStore`] with rollback-safe atomic writes.
#[derive(Debug, Clone)]
pub struct JsonFileFavoritesStore {
    storage_path: PathBuf,
    allowed_root: Option<PathBuf>,
    io_lock: Arc<Mutex<()>>,
}

impl JsonFileFavoritesStore {
    /// Creates a JSON-file-backed favorites store at `storage_path`.
    pub fn new(storage_path: impl Into<PathBuf>) -> AtlasResult<Self> {
        let storage_path = storage_path.into();
        if storage_path.as_os_str().is_empty() {
            return Err(AtlasError::Config(
                "favorites storage path must not be empty".to_owned(),
            ));
        }
        Ok(Self {
            storage_path,
            allowed_root: None,
            io_lock: Arc::new(Mutex::new(())),
        })
    }

    /// Restricts bookmarked paths to reside within `root`.
    #[must_use]
    pub fn with_allowed_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.allowed_root = Some(root.into());
        self
    }

    /// Returns the backing JSON file path.
    #[must_use]
    pub fn storage_path(&self) -> &Path {
        &self.storage_path
    }

    async fn load_unlocked(&self) -> AtlasResult<Vec<FavoriteEntry>> {
        let exists = tokio::fs::try_exists(&self.storage_path)
            .await
            .map_err(|e| AtlasError::io("checking favorites store existence", e))?;
        if !exists {
            return Ok(Vec::new());
        }
        let raw = tokio::fs::read_to_string(&self.storage_path)
            .await
            .map_err(|e| AtlasError::io("reading favorites store file", e))?;
        serde_json::from_str(&raw)
            .map_err(|e| AtlasError::Storage(format!("corrupt favorites JSON store: {e}")))
    }

    async fn save_unlocked(&self, entries: &[FavoriteEntry]) -> AtlasResult<()> {
        if let Some(parent) = self.storage_path.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| AtlasError::io("creating favorites store directory", e))?;
            }
        }

        let serialized = serde_json::to_string_pretty(entries)
            .map_err(|e| AtlasError::Storage(format!("failed to serialize favorites: {e}")))?;

        let tmp_path = self.storage_path.with_extension("json.tmp");
        let bak_path = self.storage_path.with_extension("json.bak");

        tokio::fs::write(&tmp_path, serialized)
            .await
            .map_err(|e| AtlasError::io("writing temporary favorites file", e))?;

        if let Err(first_err) = tokio::fs::rename(&tmp_path, &self.storage_path).await {
            let exists = tokio::fs::try_exists(&self.storage_path)
                .await
                .map_err(|e| AtlasError::io("checking favorites store during atomic swap", e))?;
            if !exists {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err(AtlasError::io("replacing favorites store file", first_err));
            }
            let _ = tokio::fs::remove_file(&bak_path).await;
            tokio::fs::rename(&self.storage_path, &bak_path)
                .await
                .map_err(|e| AtlasError::io("backing up existing favorites file", e))?;

            if let Err(swap_err) = tokio::fs::rename(&tmp_path, &self.storage_path).await {
                let _ = tokio::fs::rename(&bak_path, &self.storage_path).await;
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err(AtlasError::io("committing favorites store file", swap_err));
            }
            let _ = tokio::fs::remove_file(&bak_path).await;
        }

        Ok(())
    }
}

#[async_trait]
impl FavoritesStore for JsonFileFavoritesStore {
    async fn add_favorite(&self, label: &str, path: &Path) -> AtlasResult<FavoriteEntry> {
        let label = validate_label(label)?;
        let root = self.allowed_root.clone();
        let target = path.to_path_buf();
        let normalized =
            tokio::task::spawn_blocking(move || normalize_favorite_path(&target, root.as_deref()))
                .await
                .map_err(|e| {
                    AtlasError::Internal(format!("favorite path validation task failed: {e}"))
                })??;

        let _guard = self.io_lock.lock().await;
        let mut entries = self.load_unlocked().await?;
        if entries.iter().any(|e| paths_match(&e.path, &normalized)) {
            return Err(AtlasError::AlreadyExists {
                entity: "Favorite".to_owned(),
                id: normalized.display().to_string(),
            });
        }

        let entry = FavoriteEntry {
            label,
            path: normalized,
            added_at: Utc::now(),
        };
        entries.push(entry.clone());
        self.save_unlocked(&entries).await?;
        Ok(entry)
    }

    async fn remove_favorite(&self, path: &Path) -> AtlasResult<bool> {
        let root = self.allowed_root.clone();
        let target = path.to_path_buf();
        let normalized =
            tokio::task::spawn_blocking(move || normalize_favorite_path(&target, root.as_deref()))
                .await
                .map_err(|e| {
                    AtlasError::Internal(format!("favorite path validation task failed: {e}"))
                })??;

        let _guard = self.io_lock.lock().await;
        let mut entries = self.load_unlocked().await?;
        let before = entries.len();
        entries.retain(|e| !paths_match(&e.path, &normalized));
        let removed = entries.len() < before;
        if removed {
            self.save_unlocked(&entries).await?;
        }
        Ok(removed)
    }

    async fn list_favorites(&self) -> AtlasResult<Vec<FavoriteEntry>> {
        let _guard = self.io_lock.lock().await;
        self.load_unlocked().await
    }

    async fn contains_favorite(&self, path: &Path) -> AtlasResult<bool> {
        let root = self.allowed_root.clone();
        let target = path.to_path_buf();
        let normalized =
            tokio::task::spawn_blocking(move || normalize_favorite_path(&target, root.as_deref()))
                .await
                .map_err(|e| {
                    AtlasError::Internal(format!("favorite path validation task failed: {e}"))
                })??;

        let _guard = self.io_lock.lock().await;
        let entries = self.load_unlocked().await?;
        Ok(entries.iter().any(|e| paths_match(&e.path, &normalized)))
    }

    async fn rename_favorite(&self, path: &Path, new_label: &str) -> AtlasResult<FavoriteEntry> {
        let label = validate_label(new_label)?;
        let root = self.allowed_root.clone();
        let target = path.to_path_buf();
        let normalized =
            tokio::task::spawn_blocking(move || normalize_favorite_path(&target, root.as_deref()))
                .await
                .map_err(|e| {
                    AtlasError::Internal(format!("favorite path validation task failed: {e}"))
                })??;

        let _guard = self.io_lock.lock().await;
        let mut entries = self.load_unlocked().await?;
        let updated = {
            let entry = entries
                .iter_mut()
                .find(|e| paths_match(&e.path, &normalized))
                .ok_or_else(|| AtlasError::NotFound {
                    entity: "Favorite".to_owned(),
                    id: normalized.display().to_string(),
                })?;
            entry.label = label;
            entry.clone()
        };
        self.save_unlocked(&entries).await?;
        Ok(updated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn in_memory_favorites_prevents_duplicates_and_enforces_root() {
        let root = tempfile::tempdir().expect("root");
        let outside = tempfile::tempdir().expect("outside");
        let docs = root.path().join("docs");
        tokio::fs::create_dir_all(&docs).await.expect("mkdir docs");

        let store = InMemoryFavoritesStore::new().with_allowed_root(root.path());

        let added = store.add_favorite("Documents", &docs).await.expect("add");
        assert_eq!(added.label, "Documents");
        assert!(store.contains_favorite(&docs).await.expect("contains"));

        // Duplicate bookmark rejected
        assert!(matches!(
            store.add_favorite("Duplicate", &docs).await,
            Err(AtlasError::AlreadyExists { .. })
        ));

        // Empty label rejected
        assert!(matches!(
            store.add_favorite("   ", &root.path().join("other")).await,
            Err(AtlasError::Validation(_))
        ));

        // Outside root rejected
        assert!(matches!(
            store.add_favorite("Escape", outside.path()).await,
            Err(AtlasError::PathViolation(_))
        ));

        // Rename & remove
        let renamed = store
            .rename_favorite(&docs, "My Docs")
            .await
            .expect("rename");
        assert_eq!(renamed.label, "My Docs");
        assert!(store.remove_favorite(&docs).await.expect("remove"));
        assert!(!store.remove_favorite(&docs).await.expect("remove twice"));
        assert!(store.list_favorites().await.expect("list").is_empty());
    }

    #[tokio::test]
    async fn json_file_favorites_persists_across_instances() {
        let dir = tempfile::tempdir().expect("dir");
        let json_path = dir.path().join("state").join("favorites.json");
        let projects = dir.path().join("projects");
        tokio::fs::create_dir_all(&projects)
            .await
            .expect("mkdir projects");

        let store1 = JsonFileFavoritesStore::new(&json_path)
            .expect("create store")
            .with_allowed_root(dir.path());
        store1
            .add_favorite("Projects", &projects)
            .await
            .expect("add favorite");
        store1
            .rename_favorite(&projects, "Active Projects")
            .await
            .expect("rename favorite");

        // Reload from disk via a fresh instance
        let store2 = JsonFileFavoritesStore::new(&json_path)
            .expect("reload store")
            .with_allowed_root(dir.path());
        let listed = store2.list_favorites().await.expect("list reloaded");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].label, "Active Projects");
        assert!(store2.contains_favorite(&projects).await.expect("contains"));

        assert!(store2.remove_favorite(&projects).await.expect("remove"));
        assert!(store2.list_favorites().await.expect("empty").is_empty());
    }
}
