//! Unified [`AtlasRuntime`] wiring all 9 Atlas domain crates into a single headless,
//! thread-safe facade suitable for both Tauri desktop/mobile shells and integration tests.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use tokio::sync::RwLock;

use atlas_core::{
    AppConfig, AppState, AtlasError, AtlasResult, IndexJobId, NodeId, PlatformKind, SoundId,
    UiLayoutMode,
};
use atlas_extensions::ExtensionsModule;
use atlas_files::{
    DualPanelState, FilesModule, JsonFileFavoritesStore, LocalFileExplorer, LocalFileService,
    PanelId, SafeFilePreviewer,
};
use atlas_graph::{AutoLinkConfig, GraphModule, LocalAutoLinkEngine, SqliteGraphService};
use atlas_indexer::{
    ContentExtractorRegistry, IndexerModule, IndexingPolicy, IndexingScope, LocalFileDiscoverer,
    LocalIndexingController, LocalMetadataExtractor,
};
use atlas_search::{SearchModule, TantivySearchEngine};
use atlas_soundboard::{PlaybackMode, SoundboardModule, SoundboardPlayer, SqliteSoundLibrary};
use atlas_storage::{
    MetadataStore, SqliteStorage, StorageBackend, StorageModule, UserSettingRecord,
};
use atlas_vocabulary::{
    LocalLearningEngine, LocalPronunciationService, SqliteVocabularyLibrary, VocabularyModule,
};

use crate::error::{ApiError, ApiResult};
use crate::future_stubs::{DisabledSyncProvider, InMemoryExtensionHost};

pub(crate) const SETTING_THEME: &str = "atlas.ui.theme";
pub(crate) const SETTING_LAYOUT: &str = "atlas.ui.layout_mode";
pub(crate) const SETTING_MAX_CONCURRENCY: &str = "atlas.indexer.max_concurrency";
pub(crate) const SETTING_MAX_FILE_SIZE_MB: &str = "atlas.indexer.max_file_size_mb";
pub(crate) const SETTING_INDEX_ROOTS: &str = "atlas.indexer.roots";
pub(crate) const SETTING_GRAPH_PINNED: &str = "atlas.graph.pinned.v1";

/// Mutable UI/runtime preferences backed by SQLite `user_settings`.
#[derive(Debug, Clone)]
pub(crate) struct RuntimeSettings {
    pub theme: String,
    pub layout_mode: UiLayoutMode,
    pub max_concurrency: usize,
    pub max_file_size_mb: u64,
    pub indexed_roots: Vec<PathBuf>,
    pub dual_panel_active_side: PanelId,
    pub pinned_graph_nodes: HashSet<NodeId>,
    pub sound_prefs: HashMap<SoundId, (f32, bool)>,
    pub active_index_job: Option<IndexJobId>,
}

pub(crate) struct AtlasRuntimeInner {
    pub config: AppConfig,
    pub root_dir: PathBuf,
    pub app_state: AppState,
    pub storage: SqliteStorage,
    pub explorer: LocalFileExplorer,
    pub file_service: LocalFileService,
    pub previewer: SafeFilePreviewer,
    pub favorites: JsonFileFavoritesStore,
    pub dual_panel: Option<DualPanelState>,
    pub indexer: LocalIndexingController,
    pub search: TantivySearchEngine,
    pub graph: SqliteGraphService,
    pub auto_linker: LocalAutoLinkEngine,
    pub sound_library: SqliteSoundLibrary,
    pub sound_player: SoundboardPlayer,
    pub vocab_library: SqliteVocabularyLibrary,
    pub learning: LocalLearningEngine,
    pub pronunciation: LocalPronunciationService,
    pub extension_host: InMemoryExtensionHost,
    pub sync_provider: DisabledSyncProvider,
    pub settings: RwLock<RuntimeSettings>,
}

/// Thread-safe, cloneable runtime facade exposing all Atlas subsystems.
#[derive(Clone)]
pub struct AtlasRuntime {
    pub(crate) inner: Arc<AtlasRuntimeInner>,
}

impl fmt::Debug for AtlasRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AtlasRuntime")
            .field("platform", &self.inner.config.platform)
            .field("dual_panel_enabled", &self.inner.dual_panel.is_some())
            .finish()
    }
}

impl AtlasRuntime {
    /// Bootstraps a complete Local-First Atlas runtime under `config.data_dir`, confining
    /// file-browser operations to `workspace_root`.
    pub async fn bootstrap(config: AppConfig, workspace_root: PathBuf) -> AtlasResult<Self> {
        config.validate()?;
        if workspace_root.as_os_str().is_empty() {
            return Err(AtlasError::Config(
                "workspace_root must not be empty".to_owned(),
            ));
        }

        tokio::fs::create_dir_all(&config.data_dir)
            .await
            .map_err(|e| AtlasError::io("creating atlas data directory", e))?;
        tokio::fs::create_dir_all(&workspace_root)
            .await
            .map_err(|e| AtlasError::io("creating atlas workspace root", e))?;
        tokio::fs::create_dir_all(&config.backup_dir)
            .await
            .map_err(|e| AtlasError::io("creating atlas backup directory", e))?;
        tokio::fs::create_dir_all(&config.sound_library_dir)
            .await
            .map_err(|e| AtlasError::io("creating atlas sound library directory", e))?;
        tokio::fs::create_dir_all(&config.search_index_dir)
            .await
            .map_err(|e| AtlasError::io("creating atlas search index directory", e))?;

        let storage = SqliteStorage::open(&config.database_path)?;
        storage.initialize().await?;

        let app_state = AppState::new(config.clone())?;
        app_state
            .register_module(Box::new(StorageModule::with_storage(storage.clone())))
            .await?;
        app_state
            .register_module(Box::new(FilesModule::new()))
            .await?;
        app_state
            .register_module(Box::new(IndexerModule::new()))
            .await?;
        app_state
            .register_module(Box::new(SearchModule::new()))
            .await?;
        app_state
            .register_module(Box::new(GraphModule::new()))
            .await?;
        app_state
            .register_module(Box::new(SoundboardModule::new()))
            .await?;
        app_state
            .register_module(Box::new(VocabularyModule::new()))
            .await?;
        app_state
            .register_module(Box::new(ExtensionsModule::new()))
            .await?;
        let _ = app_state.start().await?;

        let root_dir = atlas_core::normalize_lexical(&workspace_root)?;
        let explorer = LocalFileExplorer::scoped(&root_dir)?;
        let file_service = LocalFileService::scoped(&root_dir, config.data_dir.join("trash"))?;
        let previewer = SafeFilePreviewer::new().with_allowed_root(&root_dir);
        let favorites = JsonFileFavoritesStore::new(config.data_dir.join("favorites.json"))?
            .with_allowed_root(&root_dir);

        // Enforce spec.md 7.2 & 13.4: Dual Panel is Desktop-only (Windows/Linux), never Android.
        let dual_panel = if config.platform.is_mobile() {
            None
        } else {
            Some(DualPanelState::new(
                config.platform,
                file_service.clone(),
                root_dir.clone(),
                root_dir.clone(),
            )?)
        };

        let search =
            TantivySearchEngine::open_or_create(&config.search_index_dir, Some(storage.clone()))?;

        let graph =
            SqliteGraphService::new(storage.clone()).with_events(app_state.events().clone());
        let auto_linker = LocalAutoLinkEngine::new(graph.clone(), AutoLinkConfig::default())?;

        let policy = IndexingPolicy {
            scope: IndexingScope::default_for(config.platform),
            excluded_paths: config.excluded_paths.clone(),
            follow_symlinks: false,
            skip_network_drives: true,
            max_file_size_bytes: config.resource_limits.max_file_size_bytes,
            max_concurrency: config.resource_limits.max_concurrent_tasks,
        };
        let indexer = LocalIndexingController::new(
            storage.clone(),
            app_state.events().clone(),
            policy,
            Arc::new(LocalFileDiscoverer::new()),
            Arc::new(LocalMetadataExtractor::new()),
            Arc::new(ContentExtractorRegistry::with_defaults()),
        )?
        .with_search_sink(Arc::new(search.clone()))
        .with_graph_sink(Arc::new(graph.clone()))
        .with_monitored_roots(vec![root_dir.clone()]);

        let sound_library = SqliteSoundLibrary::new(storage.clone(), &config.sound_library_dir)?;
        let _ = sound_library.seed_default_sounds().await?;
        let sound_player = SoundboardPlayer::headless(
            sound_library.clone(),
            PlaybackMode::Concurrent {
                max_voices: config.resource_limits.max_concurrent_sounds,
            },
        )?
        .with_events(app_state.events().clone());

        let vocab_library = SqliteVocabularyLibrary::new(storage.clone());
        let learning =
            LocalLearningEngine::new(storage.clone()).with_events(app_state.events().clone());
        let pronunciation = LocalPronunciationService::platform_tts();

        // Load persisted preferences from SQLite user_settings when present.
        let (
            theme,
            layout_mode,
            max_concurrency,
            max_file_size_mb,
            indexed_roots,
            pinned_graph_nodes,
        ) = load_persisted_settings(&storage, &config, &root_dir).await?;

        tracing::info!(
            platform = platform_to_slug(config.platform),
            dual_panel = dual_panel.is_some(),
            "atlas runtime bootstrapped"
        );

        let settings = RuntimeSettings {
            theme,
            layout_mode,
            max_concurrency,
            max_file_size_mb,
            indexed_roots,
            dual_panel_active_side: PanelId::Left,
            pinned_graph_nodes,
            sound_prefs: HashMap::new(),
            active_index_job: None,
        };

        Ok(Self {
            inner: Arc::new(AtlasRuntimeInner {
                config,
                root_dir,
                app_state,
                storage,
                explorer,
                file_service,
                previewer,
                favorites,
                dual_panel,
                indexer,
                search,
                graph,
                auto_linker,
                sound_library,
                sound_player,
                vocab_library,
                learning,
                pronunciation,
                extension_host: InMemoryExtensionHost::new(),
                sync_provider: DisabledSyncProvider,
                settings: RwLock::new(settings),
            }),
        })
    }

    /// Gracefully shuts down all registered modules and background tasks.
    pub async fn shutdown(&self) -> AtlasResult<()> {
        let _ = self
            .inner
            .app_state
            .shutdown(std::time::Duration::from_secs(3))
            .await?;
        Ok(())
    }

    /// Returns the workspace root directory managed by this runtime.
    #[must_use]
    pub fn root_dir(&self) -> &Path {
        &self.inner.root_dir
    }

    /// Returns a reference to the underlying [`InMemoryExtensionHost`].
    #[must_use]
    pub fn extension_host(&self) -> &InMemoryExtensionHost {
        &self.inner.extension_host
    }

    /// Returns a reference to the underlying [`SqliteStorage`].
    #[must_use]
    pub fn storage(&self) -> &SqliteStorage {
        &self.inner.storage
    }

    pub(crate) async fn persist_setting(&self, key: &str, value_json: String) -> AtlasResult<()> {
        self.inner
            .storage
            .set_setting(&UserSettingRecord {
                key: key.to_owned(),
                value_json,
                updated_at: Utc::now(),
            })
            .await
    }

    pub(crate) async fn reload_persisted_settings(&self) -> AtlasResult<()> {
        let (theme, layout_mode, max_concurrency, max_file_size_mb, indexed_roots, pinned) =
            load_persisted_settings(
                &self.inner.storage,
                &self.inner.config,
                &self.inner.root_dir,
            )
            .await?;
        let mut guard = self.inner.settings.write().await;
        guard.theme = theme;
        guard.layout_mode = layout_mode;
        guard.max_concurrency = max_concurrency;
        guard.max_file_size_mb = max_file_size_mb;
        guard.indexed_roots = indexed_roots;
        guard.pinned_graph_nodes = pinned;
        Ok(())
    }

    /// Validates that a WebView-supplied local file path stays strictly within either
    /// Atlas's workspace `root_dir` or internal `data_dir` (spec.md 17.1 & 17.3).
    ///
    /// Rejects empty paths, NUL bytes, `..` traversal segments, symlink escapes, and
    /// any path outside both allowed roots with `code = "path_violation"`.
    pub(crate) fn resolve_confined_path(&self, raw: &str, field_name: &str) -> ApiResult<PathBuf> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ApiError::new(
                "path_violation",
                format!("{field_name} must not be empty"),
            ));
        }
        if trimmed.contains('\0') {
            return Err(ApiError::new(
                "path_violation",
                format!("{field_name} contains NUL byte"),
            ));
        }
        let candidate = Path::new(trimmed);
        if candidate
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(ApiError::new(
                "path_violation",
                format!("{field_name} must not contain parent-directory traversal ('..')"),
            ));
        }

        if let Ok(resolved) = atlas_core::validate_within_root(&self.inner.root_dir, candidate) {
            return Ok(resolved);
        }
        if let Ok(resolved) =
            atlas_core::validate_within_root(&self.inner.config.data_dir, candidate)
        {
            return Ok(resolved);
        }

        Err(ApiError::new(
            "path_violation",
            format!("{field_name} must stay within Atlas workspace or data directory"),
        ))
    }

    /// Validates a confined write/restore target path and additionally forbids targeting
    /// the live SQLite database file or its `-wal` / `-shm` / `-journal` sidecars.
    pub(crate) fn resolve_confined_write_path(
        &self,
        raw: &str,
        field_name: &str,
    ) -> ApiResult<PathBuf> {
        let resolved = self.resolve_confined_path(raw, field_name)?;
        if self.is_live_database_path(&resolved) {
            return Err(ApiError::new(
                "path_violation",
                format!("{field_name} cannot target the live Atlas SQLite database"),
            ));
        }
        Ok(resolved)
    }

    pub(crate) fn is_live_database_path(&self, candidate: &Path) -> bool {
        let db_base = atlas_core::validate_within_root(
            &self.inner.config.data_dir,
            &self.inner.config.database_path,
        )
        .or_else(|_| atlas_core::normalize_lexical(&self.inner.config.database_path))
        .unwrap_or_else(|_| self.inner.config.database_path.clone());

        let mut protected = Vec::with_capacity(4);
        protected.push(db_base.clone());
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut os = OsString::from(db_base.as_os_str());
            os.push(suffix);
            protected.push(PathBuf::from(os));
        }

        protected.iter().any(|p| paths_match_platform(candidate, p))
    }
}

fn paths_match_platform(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

type PersistedSettingsTuple = (
    String,
    UiLayoutMode,
    usize,
    u64,
    Vec<PathBuf>,
    HashSet<NodeId>,
);

async fn load_persisted_settings(
    storage: &SqliteStorage,
    config: &AppConfig,
    root_dir: &Path,
) -> AtlasResult<PersistedSettingsTuple> {
    let theme = storage
        .get_setting(SETTING_THEME)
        .await?
        .and_then(|r| serde_json::from_str::<String>(&r.value_json).ok())
        .filter(|v| v == "light" || v == "dark")
        .unwrap_or_else(|| "light".to_owned());

    let layout_mode = storage
        .get_setting(SETTING_LAYOUT)
        .await?
        .and_then(|r| serde_json::from_str::<String>(&r.value_json).ok())
        .and_then(|v| parse_layout_mode(&v).ok())
        .map(|mode| clamp_layout_for_platform(config.platform, mode))
        .unwrap_or_else(|| clamp_layout_for_platform(config.platform, config.ui_mode));

    let max_concurrency = storage
        .get_setting(SETTING_MAX_CONCURRENCY)
        .await?
        .and_then(|r| serde_json::from_str::<usize>(&r.value_json).ok())
        .filter(|&c| (1..=64).contains(&c))
        .unwrap_or(config.resource_limits.max_concurrent_tasks);

    let default_mb = (config.resource_limits.max_file_size_bytes / (1024 * 1024)).max(1);
    let max_file_size_mb = storage
        .get_setting(SETTING_MAX_FILE_SIZE_MB)
        .await?
        .and_then(|r| serde_json::from_str::<u64>(&r.value_json).ok())
        .filter(|&mb| (1..=4096).contains(&mb))
        .unwrap_or(default_mb);

    let indexed_roots = storage
        .get_setting(SETTING_INDEX_ROOTS)
        .await?
        .and_then(|r| serde_json::from_str::<Vec<PathBuf>>(&r.value_json).ok())
        .map(|paths| {
            paths
                .into_iter()
                .filter_map(|p| atlas_core::validate_within_root(root_dir, &p).ok())
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec![root_dir.to_path_buf()]);

    let pinned_graph_nodes = storage
        .get_setting(SETTING_GRAPH_PINNED)
        .await?
        .and_then(|r| serde_json::from_str::<Vec<NodeId>>(&r.value_json).ok())
        .map(|v| v.into_iter().collect())
        .unwrap_or_default();

    Ok((
        theme,
        layout_mode,
        max_concurrency,
        max_file_size_mb,
        indexed_roots,
        pinned_graph_nodes,
    ))
}

pub(crate) fn platform_to_slug(platform: PlatformKind) -> &'static str {
    match platform {
        PlatformKind::Windows => "windows",
        PlatformKind::Linux => "linux",
        PlatformKind::Android => "android",
    }
}

pub(crate) fn layout_mode_to_slug(mode: UiLayoutMode) -> &'static str {
    match mode {
        UiLayoutMode::DesktopExplorer => "desktop_explorer",
        UiLayoutMode::DesktopDualPanel => "desktop_dual_panel",
        UiLayoutMode::MobileSinglePanel => "mobile_single_panel",
    }
}

pub(crate) fn parse_layout_mode(slug: &str) -> AtlasResult<UiLayoutMode> {
    match slug.trim() {
        "desktop_explorer" => Ok(UiLayoutMode::DesktopExplorer),
        "desktop_dual_panel" => Ok(UiLayoutMode::DesktopDualPanel),
        "mobile_single_panel" => Ok(UiLayoutMode::MobileSinglePanel),
        other => Err(AtlasError::Validation(format!(
            "unknown layout_mode '{other}'"
        ))),
    }
}

pub(crate) fn clamp_layout_for_platform(
    platform: PlatformKind,
    requested: UiLayoutMode,
) -> UiLayoutMode {
    if platform.is_mobile() {
        UiLayoutMode::MobileSinglePanel
    } else {
        requested
    }
}
