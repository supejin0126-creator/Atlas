//! Home/System, Files, and Dual Panel commands on [`AtlasRuntime`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::Utc;
use tokio::io::AsyncWriteExt;

use atlas_core::{ModuleHealth, ModuleId};
use atlas_files::{
    validate_file_name, ConflictPolicy, DirectoryExplorer, DualPanelController, FavoritesStore,
    FileEntry, FileFilter, FileOperations, FilePreviewer, PanelId, PreviewKind, SortField,
    SortOrder, DELETE_CONSENT_ACTION,
};
use atlas_soundboard::AudioLibrary;
use atlas_storage::{GraphStore, MetadataStore, VocabularyStore};

use crate::dto::{
    AppInfoDto, BreadcrumbDto, DirectoryListingDto, DualPanelCloseTabRequest, DualPanelPathRequest,
    DualPanelSetActiveRequest, DualPanelStateDto, DualPanelTransferRequest, DuplicateGroupDto,
    FavoriteItemDto, FileItemDto, FileOpResultDto, FilePreviewDto, FilePropertiesDto,
    FilesCopyMoveRequest, FilesCreateDirRequest, FilesCreateFileRequest, FilesDeleteRequest,
    FilesDeleteResponse, FilesFindDuplicatesRequest, FilesListDirRequest, FilesPreviewRequest,
    FilesPropertiesRequest, FilesRenameRequest, FilesToggleFavoriteRequest,
    FilesToggleFavoriteResponse, HomeStatsDto, HomeSummaryDto, ModuleStatusDto, PanelTabDto,
    VocabDailyStatsRequest,
};
use crate::error::{require_consent, ApiError, ApiResult};
use crate::future_stubs::{AiStatusDto, SyncProvider};
use crate::runtime::{layout_mode_to_slug, platform_to_slug, AtlasRuntime};

impl AtlasRuntime {
    // -----------------------------------------------------------------------
    // 1. System / Home
    // -----------------------------------------------------------------------

    /// Returns platform, layout capability, theme, and disabled Future Sync/AI status.
    pub async fn get_app_info(&self) -> ApiResult<AppInfoDto> {
        let settings = self.inner.settings.read().await;
        let sync_status = self.inner.sync_provider.status().await?;
        let ai_status = AiStatusDto::disabled();

        Ok(AppInfoDto {
            version: self.inner.config.app_version.clone(),
            platform: platform_to_slug(self.inner.config.platform).to_owned(),
            layout_mode: layout_mode_to_slug(settings.layout_mode).to_owned(),
            dual_panel_supported: self.inner.dual_panel.is_some(),
            root_dir: self.inner.root_dir.display().to_string(),
            data_dir: self.inner.config.data_dir.display().to_string(),
            theme: settings.theme.clone(),
            ai_enabled: self.inner.config.ai_enabled,
            sync_status,
            ai_status,
        })
    }

    /// Aggregates workspace counters, modules, favorites, recent files, indexing status,
    /// and today's vocabulary stats for the Home screen.
    pub async fn get_home_summary(&self) -> ApiResult<HomeSummaryDto> {
        let app_info = self.get_app_info().await?;

        let module_ids = [
            (ModuleId::Storage, "Atlas Storage"),
            (ModuleId::Files, "Atlas Files"),
            (ModuleId::Indexer, "Atlas Indexer"),
            (ModuleId::Search, "Atlas Search"),
            (ModuleId::Graph, "Atlas Graph"),
            (ModuleId::Soundboard, "Atlas Soundboard"),
            (ModuleId::Vocabulary, "Atlas Vocabulary"),
            (ModuleId::Extensions, "Atlas Extensions"),
        ];
        let mut modules = Vec::with_capacity(module_ids.len());
        for (id, name) in module_ids {
            let health = match self.inner.app_state.module_status(&id).await {
                Some(ModuleHealth::Running) => "running",
                Some(ModuleHealth::Stopped) => "stopped",
                Some(ModuleHealth::Disabled) => "disabled",
                Some(ModuleHealth::Degraded { .. }) => "degraded",
                Some(ModuleHealth::Faulted { .. }) => "faulted",
                Some(ModuleHealth::Uninitialized) | None => "uninitialized",
            };
            modules.push(ModuleStatusDto {
                id: id.to_string(),
                name: name.to_owned(),
                health: health.to_owned(),
            });
        }

        let favorites = self.files_list_favorites().await?;
        let fav_paths: HashSet<String> = favorites.iter().map(|f| f.path.clone()).collect();

        let mut indexed_files = self.inner.storage.list_files(false).await?;
        let total_files = indexed_files.len() as u64;
        indexed_files.sort_by_key(|a| std::cmp::Reverse(a.modified_at));
        let recent_files = indexed_files
            .into_iter()
            .take(8)
            .map(|f| {
                let path_str = f.path.display().to_string();
                let is_favorite = fav_paths.contains(&path_str);
                FileItemDto {
                    path: path_str,
                    name: f.name,
                    is_dir: false,
                    size_bytes: f.size_bytes,
                    extension: f.extension,
                    modified_at: f.modified_at.map(|ts| ts.to_rfc3339()),
                    is_hidden: false,
                    is_favorite,
                }
            })
            .collect();

        let nodes = self.inner.storage.list_nodes(None).await?;
        let mut seen_edges = HashSet::new();
        for n in &nodes {
            for e in self.inner.storage.edges_for_node(n.id).await? {
                seen_edges.insert(e.id);
            }
        }
        let collections = self.inner.storage.list_collections().await?;
        let tags = self.inner.storage.list_tags().await?;
        let sounds = self.inner.sound_library.list_sounds(None).await?;
        let decks = self.inner.storage.list_decks().await?;
        let mut total_words: u64 = 0;
        for d in &decks {
            total_words += self
                .inner
                .storage
                .list_vocabulary_by_deck(d.id)
                .await?
                .len() as u64;
        }
        let due_words_count = self
            .inner
            .storage
            .list_due_schedules(Utc::now(), None)
            .await?
            .len() as u64;

        let indexing_progress = self.indexing_get_status().await?;
        let today_vocab = self
            .vocab_daily_stats(VocabDailyStatsRequest::default())
            .await?;

        Ok(HomeSummaryDto {
            app_info,
            modules,
            favorites,
            recent_files,
            indexing_progress,
            stats: HomeStatsDto {
                total_files,
                total_nodes: nodes.len() as u64,
                total_edges: seen_edges.len() as u64,
                total_collections: collections.len() as u64,
                total_tags: tags.len() as u64,
                total_sounds: sounds.len() as u64,
                total_decks: decks.len() as u64,
                total_words,
                due_words_count,
            },
            today_vocab,
        })
    }

    // -----------------------------------------------------------------------
    // 2. Files
    // -----------------------------------------------------------------------

    /// Lists entries, breadcrumbs, and parent navigation for a directory within workspace root.
    pub async fn files_list_dir(&self, req: FilesListDirRequest) -> ApiResult<DirectoryListingDto> {
        let target = if req.path.trim().is_empty() {
            self.inner.root_dir.clone()
        } else {
            PathBuf::from(&req.path)
        };
        let resolved = self.inner.explorer.resolve_path(&target)?;
        let sort = parse_sort_field(req.sort_by.as_deref())?;
        let order = if req.descending.unwrap_or(false) {
            SortOrder::Descending
        } else {
            SortOrder::Ascending
        };
        let filter = FileFilter {
            name_contains: req
                .filter_query
                .and_then(|q| (!q.trim().is_empty()).then(|| q.trim().to_owned())),
            extensions: Vec::new(),
            include_hidden: req.include_hidden.unwrap_or(false),
        };

        let raw_entries = self
            .inner
            .explorer
            .list_directory(&resolved, sort, order, &filter)
            .await?;
        let breadcrumbs = self
            .inner
            .explorer
            .breadcrumbs(&resolved)?
            .into_iter()
            .map(|b| BreadcrumbDto {
                name: b.label,
                path: b.path.display().to_string(),
            })
            .collect();

        let favs = self.inner.favorites.list_favorites().await?;
        let fav_set: HashSet<PathBuf> = favs.into_iter().map(|f| f.path).collect();

        let parent_path = if resolved == self.inner.root_dir {
            None
        } else {
            resolved
                .parent()
                .and_then(|p| self.inner.explorer.resolve_path(p).ok())
                .map(|p| p.display().to_string())
        };

        let entries: Vec<FileItemDto> = raw_entries
            .into_iter()
            .map(|e| file_entry_to_dto(e, &fav_set))
            .collect();
        let total_count = entries.len();

        Ok(DirectoryListingDto {
            current_path: resolved.display().to_string(),
            parent_path,
            breadcrumbs,
            entries,
            total_count,
        })
    }

    /// Produces an isolated, size-bounded safe preview for a file.
    pub async fn files_preview(&self, req: FilesPreviewRequest) -> ApiResult<FilePreviewDto> {
        let preview = self.inner.previewer.preview(Path::new(&req.path)).await?;
        let name = preview
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let kind = match preview.kind {
            PreviewKind::Text => "text",
            PreviewKind::Markdown => "markdown",
            PreviewKind::Json => "json",
            PreviewKind::Csv => "csv",
            PreviewKind::ImageMetadata => "image",
            PreviewKind::AudioMetadata => "audio",
            PreviewKind::Unsupported => "binary",
        };
        Ok(FilePreviewDto {
            path: preview.path.display().to_string(),
            name,
            kind: kind.to_owned(),
            size_bytes: preview.total_size_bytes,
            mime_hint: preview.metadata.mime_hint,
            text_content: preview.text.map(|r| r.into_inner()),
            truncated: preview.truncated,
        })
    }

    /// Returns detailed file properties and optional streaming SHA-256 digest.
    pub async fn files_properties(
        &self,
        req: FilesPropertiesRequest,
    ) -> ApiResult<FilePropertiesDto> {
        let props = self
            .inner
            .explorer
            .inspect_properties(Path::new(&req.path))
            .await?;
        let sha256 = if req.compute_hash.unwrap_or(false) && !props.entry.is_dir {
            Some(
                self.inner
                    .file_service
                    .compute_hash(&props.entry.path)
                    .await?,
            )
        } else {
            props.content_hash
        };

        Ok(FilePropertiesDto {
            path: props.entry.path.display().to_string(),
            name: props.entry.name,
            is_dir: props.entry.is_dir,
            size_bytes: props.entry.size_bytes,
            extension: props.entry.extension,
            modified_at: props.entry.modified_at.map(|ts| ts.to_rfc3339()),
            created_at: props.created_at.map(|ts| ts.to_rfc3339()),
            readonly: props.read_only,
            sha256,
        })
    }

    /// Creates a new subdirectory inside `parent_path`.
    pub async fn files_create_dir(&self, req: FilesCreateDirRequest) -> ApiResult<FileItemDto> {
        validate_file_name(&req.name)?;
        let parent = self
            .inner
            .file_service
            .resolve_path(Path::new(&req.parent_path))?;
        let target = parent.join(&req.name);
        self.inner.file_service.create_directory(&target).await?;
        let props = self.inner.explorer.inspect_properties(&target).await?;
        let is_fav = self.inner.favorites.contains_favorite(&target).await?;
        Ok(FileItemDto {
            path: props.entry.path.display().to_string(),
            name: props.entry.name,
            is_dir: props.entry.is_dir,
            size_bytes: props.entry.size_bytes,
            extension: props.entry.extension,
            modified_at: props.entry.modified_at.map(|ts| ts.to_rfc3339()),
            is_hidden: is_hidden_name(&req.name),
            is_favorite: is_fav,
        })
    }

    /// Creates a new UTF-8 file inside `parent_path` without overwriting existing entries.
    pub async fn files_create_file(&self, req: FilesCreateFileRequest) -> ApiResult<FileItemDto> {
        validate_file_name(&req.name)?;
        let parent = self
            .inner
            .file_service
            .resolve_path(Path::new(&req.parent_path))?;
        let target = self
            .inner
            .file_service
            .resolve_path(&parent.join(&req.name))?;
        let body = req.content.unwrap_or_default();
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .await
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    ApiError::new(
                        "already_exists",
                        "file or directory already exists at target path",
                    )
                } else {
                    ApiError::new("io", e.to_string())
                }
            })?;
        file.write_all(body.as_bytes())
            .await
            .map_err(|e| ApiError::new("io", e.to_string()))?;
        file.flush()
            .await
            .map_err(|e| ApiError::new("io", e.to_string()))?;

        // Best-effort live index update so new text/markdown files appear in Search/Graph.
        if let Err(err) = self.inner.indexer.index_single_path(&target).await {
            tracing::warn!(error = %err, "best-effort live indexing failed after files_create_file");
        }

        let props = self.inner.explorer.inspect_properties(&target).await?;
        let is_fav = self.inner.favorites.contains_favorite(&target).await?;
        Ok(FileItemDto {
            path: props.entry.path.display().to_string(),
            name: props.entry.name,
            is_dir: props.entry.is_dir,
            size_bytes: props.entry.size_bytes,
            extension: props.entry.extension,
            modified_at: props.entry.modified_at.map(|ts| ts.to_rfc3339()),
            is_hidden: is_hidden_name(&req.name),
            is_favorite: is_fav,
        })
    }

    /// Renames a file or directory within its parent folder.
    pub async fn files_rename(&self, req: FilesRenameRequest) -> ApiResult<FileItemDto> {
        let new_path = self
            .inner
            .file_service
            .rename_entry(Path::new(&req.path), &req.new_name)
            .await?;
        let props = self.inner.explorer.inspect_properties(&new_path).await?;
        let is_fav = self.inner.favorites.contains_favorite(&new_path).await?;
        Ok(FileItemDto {
            path: props.entry.path.display().to_string(),
            name: props.entry.name.clone(),
            is_dir: props.entry.is_dir,
            size_bytes: props.entry.size_bytes,
            extension: props.entry.extension,
            modified_at: props.entry.modified_at.map(|ts| ts.to_rfc3339()),
            is_hidden: is_hidden_name(&props.entry.name),
            is_favorite: is_fav,
        })
    }

    /// Copies a file or directory into `target_dir`.
    pub async fn files_copy(&self, req: FilesCopyMoveRequest) -> ApiResult<FileOpResultDto> {
        let policy = parse_conflict_policy(req.conflict_policy.as_deref())?;
        let src = self
            .inner
            .file_service
            .resolve_path(Path::new(&req.source_path))?;
        let dir = self
            .inner
            .file_service
            .resolve_path(Path::new(&req.target_dir))?;
        let file_name = src
            .file_name()
            .ok_or_else(|| ApiError::validation("source_path has no file name"))?;
        let dest = dir.join(file_name);
        let existed_before = tokio::fs::try_exists(&dest).await.unwrap_or(false);
        let final_path = self
            .inner
            .file_service
            .copy_entry(&src, &dest, policy)
            .await?;
        let skipped = policy == ConflictPolicy::Skip && existed_before && final_path == dest;
        Ok(FileOpResultDto {
            destination_path: final_path.display().to_string(),
            skipped,
        })
    }

    /// Moves a file or directory into `target_dir`.
    pub async fn files_move(&self, req: FilesCopyMoveRequest) -> ApiResult<FileOpResultDto> {
        let policy = parse_conflict_policy(req.conflict_policy.as_deref())?;
        let src = self
            .inner
            .file_service
            .resolve_path(Path::new(&req.source_path))?;
        let dir = self
            .inner
            .file_service
            .resolve_path(Path::new(&req.target_dir))?;
        let file_name = src
            .file_name()
            .ok_or_else(|| ApiError::validation("source_path has no file name"))?;
        let dest = dir.join(file_name);
        let existed_before = tokio::fs::try_exists(&dest).await.unwrap_or(false);
        let final_path = self
            .inner
            .file_service
            .move_entry(&src, &dest, policy)
            .await?;
        let skipped = policy == ConflictPolicy::Skip && existed_before && final_path == dest;
        Ok(FileOpResultDto {
            destination_path: final_path.display().to_string(),
            skipped,
        })
    }

    /// Deletes or trashes a file/directory; strictly enforces explicit user confirmation (`ConsentToken`).
    pub async fn files_delete(&self, req: FilesDeleteRequest) -> ApiResult<FilesDeleteResponse> {
        let consent = require_consent(DELETE_CONSENT_ACTION, req.confirmed)?;
        let before_ids: HashSet<_> = if req.to_trash {
            self.inner
                .file_service
                .list_trash()
                .await?
                .into_iter()
                .map(|t| t.id)
                .collect()
        } else {
            HashSet::new()
        };

        self.inner
            .file_service
            .delete_entry(Path::new(&req.path), req.to_trash, &consent)
            .await?;

        let trashed_id = if req.to_trash {
            self.inner
                .file_service
                .list_trash()
                .await?
                .into_iter()
                .find(|t| !before_ids.contains(&t.id))
                .map(|t| t.id.to_string())
        } else {
            None
        };

        Ok(FilesDeleteResponse {
            deleted: true,
            trashed_id,
        })
    }

    /// Lists all bookmarked favorite paths.
    pub async fn files_list_favorites(&self) -> ApiResult<Vec<FavoriteItemDto>> {
        let favs = self.inner.favorites.list_favorites().await?;
        let mut out = Vec::with_capacity(favs.len());
        for fav in favs {
            let is_dir = tokio::fs::metadata(&fav.path)
                .await
                .map(|m| m.is_dir())
                .unwrap_or(false);
            out.push(FavoriteItemDto {
                path: fav.path.display().to_string(),
                label: fav.label,
                is_dir,
            });
        }
        Ok(out)
    }

    /// Toggles favorite status for `path`.
    pub async fn files_toggle_favorite(
        &self,
        req: FilesToggleFavoriteRequest,
    ) -> ApiResult<FilesToggleFavoriteResponse> {
        let target = Path::new(&req.path);
        let is_favorite = if self.inner.favorites.contains_favorite(target).await? {
            let _ = self.inner.favorites.remove_favorite(target).await?;
            false
        } else {
            let label = req
                .label
                .filter(|l| !l.trim().is_empty())
                .or_else(|| target.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "Workspace".to_owned());
            let _ = self.inner.favorites.add_favorite(&label, target).await?;
            true
        };
        let favorites = self.files_list_favorites().await?;
        Ok(FilesToggleFavoriteResponse {
            is_favorite,
            favorites,
        })
    }

    /// Scans `root_path` for byte-identical duplicate files using two-stage size + SHA-256 hashing.
    pub async fn files_find_duplicates(
        &self,
        req: FilesFindDuplicatesRequest,
    ) -> ApiResult<Vec<DuplicateGroupDto>> {
        let root = if req.root_path.trim().is_empty() {
            self.inner.root_dir.clone()
        } else {
            PathBuf::from(&req.root_path)
        };
        let groups = self
            .inner
            .file_service
            .find_duplicates(&root, tokio_util::sync::CancellationToken::new())
            .await?;
        Ok(groups
            .into_iter()
            .map(|g| DuplicateGroupDto {
                sha256: g.content_hash,
                size_bytes: g.size_bytes,
                paths: g
                    .paths
                    .into_iter()
                    .map(|p| p.display().to_string())
                    .collect(),
            })
            .collect())
    }

    // -----------------------------------------------------------------------
    // 3. Dual Panel (Desktop only; strictly rejected on Android)
    // -----------------------------------------------------------------------

    /// Returns the Dual Panel tab state (or `supported: false` on Android).
    pub async fn dual_panel_get_state(&self) -> ApiResult<DualPanelStateDto> {
        let Some(dp) = &self.inner.dual_panel else {
            return Ok(DualPanelStateDto {
                supported: false,
                active_side: "left".to_owned(),
                left_tabs: Vec::new(),
                left_active_index: 0,
                right_tabs: Vec::new(),
                right_active_index: 0,
            });
        };
        let left = dp.snapshot(PanelId::Left)?;
        let right = dp.snapshot(PanelId::Right)?;
        let active_side = match self.inner.settings.read().await.dual_panel_active_side {
            PanelId::Left => "left",
            PanelId::Right => "right",
        };
        Ok(DualPanelStateDto {
            supported: true,
            active_side: active_side.to_owned(),
            left_tabs: left
                .tabs
                .into_iter()
                .map(|t| PanelTabDto {
                    id: t.id.to_string(),
                    title: t.title,
                    path: t.current_path.display().to_string(),
                })
                .collect(),
            left_active_index: left.active_tab_index,
            right_tabs: right
                .tabs
                .into_iter()
                .map(|t| PanelTabDto {
                    id: t.id.to_string(),
                    title: t.title,
                    path: t.current_path.display().to_string(),
                })
                .collect(),
            right_active_index: right.active_tab_index,
        })
    }

    /// Opens a new tab in the specified Dual Panel pane (Desktop only).
    pub async fn dual_panel_open_tab(
        &self,
        req: DualPanelPathRequest,
    ) -> ApiResult<DualPanelStateDto> {
        let dp = self.require_dual_panel()?;
        let side = parse_panel_side(&req.side)?;
        let path = if req.path.trim().is_empty() {
            self.inner.root_dir.clone()
        } else {
            PathBuf::from(&req.path)
        };
        let _ = dp.open_tab(side, path)?;
        self.inner.settings.write().await.dual_panel_active_side = side;
        self.dual_panel_get_state().await
    }

    /// Closes a tab by index in the specified Dual Panel pane (Desktop only).
    pub async fn dual_panel_close_tab(
        &self,
        req: DualPanelCloseTabRequest,
    ) -> ApiResult<DualPanelStateDto> {
        let dp = self.require_dual_panel()?;
        let side = parse_panel_side(&req.side)?;
        let snap = dp.snapshot(side)?;
        let tab = snap.tabs.get(req.index).ok_or_else(|| {
            ApiError::validation(format!("tab index {} out of bounds", req.index))
        })?;
        dp.close_tab(side, tab.id)?;
        self.dual_panel_get_state().await
    }

    /// Navigates the active tab of a Dual Panel pane to `path` (Desktop only).
    pub async fn dual_panel_navigate(
        &self,
        req: DualPanelPathRequest,
    ) -> ApiResult<DualPanelStateDto> {
        let dp = self.require_dual_panel()?;
        let side = parse_panel_side(&req.side)?;
        dp.navigate_panel(side, Path::new(&req.path)).await?;
        self.inner.settings.write().await.dual_panel_active_side = side;
        self.dual_panel_get_state().await
    }

    /// Sets the active pane and optionally selects a tab index (Desktop only).
    pub async fn dual_panel_set_active(
        &self,
        req: DualPanelSetActiveRequest,
    ) -> ApiResult<DualPanelStateDto> {
        let dp = self.require_dual_panel()?;
        let side = parse_panel_side(&req.side)?;
        if let Some(idx) = req.tab_index {
            dp.select_tab(side, idx)?;
        }
        self.inner.settings.write().await.dual_panel_active_side = side;
        self.dual_panel_get_state().await
    }

    /// Copies or moves an item from `source_side` into the active directory of the opposite pane.
    pub async fn dual_panel_transfer(
        &self,
        req: DualPanelTransferRequest,
    ) -> ApiResult<FileOpResultDto> {
        let dp = self.require_dual_panel()?;
        let source_side = parse_panel_side(&req.source_side)?;
        let target_side = match source_side {
            PanelId::Left => PanelId::Right,
            PanelId::Right => PanelId::Left,
        };
        let target_dir = dp.active_path(target_side)?;
        let copy_move_req = FilesCopyMoveRequest {
            source_path: req.source_path,
            target_dir: target_dir.display().to_string(),
            conflict_policy: req.conflict_policy,
        };
        match req.operation.trim() {
            "copy" => self.files_copy(copy_move_req).await,
            "move" => self.files_move(copy_move_req).await,
            other => Err(ApiError::validation(format!(
                "invalid dual_panel_transfer operation '{other}'; expected 'copy' or 'move'"
            ))),
        }
    }

    fn require_dual_panel(&self) -> ApiResult<&atlas_files::DualPanelState> {
        self.inner.dual_panel.as_ref().ok_or_else(|| {
            ApiError::new(
                "config",
                "Dual Panel mode is not supported on mobile platforms (spec.md 7.2 & 13.4)",
            )
        })
    }
}

fn file_entry_to_dto(entry: FileEntry, fav_set: &HashSet<PathBuf>) -> FileItemDto {
    let is_favorite = fav_set.contains(&entry.path);
    let is_hidden = is_hidden_name(&entry.name);
    FileItemDto {
        path: entry.path.display().to_string(),
        name: entry.name,
        is_dir: entry.is_dir,
        size_bytes: entry.size_bytes,
        extension: entry.extension,
        modified_at: entry.modified_at.map(|ts| ts.to_rfc3339()),
        is_hidden,
        is_favorite,
    }
}

fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.')
}

fn parse_sort_field(raw: Option<&str>) -> ApiResult<SortField> {
    match raw.unwrap_or("name").trim() {
        "name" => Ok(SortField::Name),
        "size" => Ok(SortField::Size),
        "modified_at" => Ok(SortField::ModifiedAt),
        "extension" => Ok(SortField::Extension),
        other => Err(ApiError::validation(format!("unknown sort_by '{other}'"))),
    }
}

fn parse_conflict_policy(raw: Option<&str>) -> ApiResult<ConflictPolicy> {
    match raw.unwrap_or("rename").trim() {
        "rename" => Ok(ConflictPolicy::Rename),
        "overwrite" => Ok(ConflictPolicy::Overwrite),
        "skip" => Ok(ConflictPolicy::Skip),
        other => Err(ApiError::validation(format!(
            "unknown conflict_policy '{other}'"
        ))),
    }
}

fn parse_panel_side(raw: &str) -> ApiResult<PanelId> {
    match raw.trim() {
        "left" => Ok(PanelId::Left),
        "right" => Ok(PanelId::Right),
        other => Err(ApiError::validation(format!(
            "invalid panel side '{other}'; expected 'left' or 'right'"
        ))),
    }
}
