//! Desktop Dual Panel file manager controller with independent Left/Right tabs
//! and explicit mobile platform guard (spec.md 7.2 & 13.4).

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use atlas_core::{AtlasError, AtlasResult, PlatformKind};

use crate::operations::LocalFileService;
use crate::{BatchOperationProgress, ConflictPolicy, DualPanelController, PanelId};

/// Single navigation tab inside a Dual Panel pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelTab {
    /// Unique tab identifier.
    pub id: Uuid,
    /// Display title derived from the current directory name.
    pub title: String,
    /// Active directory path for this tab.
    pub current_path: PathBuf,
}

impl PanelTab {
    fn new(path: PathBuf) -> Self {
        let title = tab_title_for(&path);
        Self {
            id: Uuid::new_v4(),
            title,
            current_path: path,
        }
    }
}

/// Immutable snapshot of one pane's tab strip and active selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelSnapshot {
    /// Pane identifier (`Left` or `Right`).
    pub panel: PanelId,
    /// Ordered tabs open in this pane.
    pub tabs: Vec<PanelTab>,
    /// Index of the currently active tab.
    pub active_tab_index: usize,
}

#[derive(Debug)]
struct PaneState {
    tabs: Vec<PanelTab>,
    active_index: usize,
}

impl PaneState {
    fn new(initial_path: PathBuf) -> Self {
        Self {
            tabs: vec![PanelTab::new(initial_path)],
            active_index: 0,
        }
    }

    fn active_tab(&self) -> &PanelTab {
        &self.tabs[self.active_index]
    }

    fn active_tab_mut(&mut self) -> &mut PanelTab {
        &mut self.tabs[self.active_index]
    }
}

#[derive(Debug)]
struct DualPanelInner {
    left: PaneState,
    right: PaneState,
}

/// Thread-safe Dual Panel controller supporting independent tabs and cross-panel transfers.
///
/// Enforces spec.md 7.2 & 13.4: refuses construction on [`PlatformKind::Android`].
#[derive(Debug, Clone)]
pub struct DualPanelState {
    platform: PlatformKind,
    service: LocalFileService,
    inner: Arc<RwLock<DualPanelInner>>,
}

impl DualPanelState {
    /// Constructs a new Dual Panel state for desktop platforms (`Windows` / `Linux`).
    ///
    /// Returns [`AtlasError::Config`] on mobile platforms ([`PlatformKind::Android`]).
    pub fn new(
        platform: PlatformKind,
        service: LocalFileService,
        left_initial: PathBuf,
        right_initial: PathBuf,
    ) -> AtlasResult<Self> {
        if platform.is_mobile() {
            return Err(AtlasError::Config(
                "Dual Panel mode is not supported on mobile platforms (spec.md 7.2 & 13.4)"
                    .to_owned(),
            ));
        }

        let left_resolved = service.resolve_path(&left_initial)?;
        let right_resolved = service.resolve_path(&right_initial)?;

        Ok(Self {
            platform,
            service,
            inner: Arc::new(RwLock::new(DualPanelInner {
                left: PaneState::new(left_resolved),
                right: PaneState::new(right_resolved),
            })),
        })
    }

    /// Returns the desktop platform this Dual Panel controller was created for.
    #[must_use]
    pub const fn platform(&self) -> PlatformKind {
        self.platform
    }

    /// Opens a new tab in `panel` pointed at `path` and activates it.
    pub fn open_tab(&self, panel: PanelId, path: PathBuf) -> AtlasResult<Uuid> {
        let resolved = self.service.resolve_path(&path)?;
        let mut guard = self
            .inner
            .write()
            .map_err(|_| AtlasError::Internal("dual panel state lock poisoned".to_owned()))?;
        let pane = pane_mut(&mut guard, panel);
        let tab = PanelTab::new(resolved);
        let id = tab.id;
        pane.tabs.push(tab);
        pane.active_index = pane.tabs.len() - 1;
        Ok(id)
    }

    /// Closes a tab by `tab_id` in `panel`. Refuses to close the last remaining tab.
    pub fn close_tab(&self, panel: PanelId, tab_id: Uuid) -> AtlasResult<()> {
        let mut guard = self
            .inner
            .write()
            .map_err(|_| AtlasError::Internal("dual panel state lock poisoned".to_owned()))?;
        let pane = pane_mut(&mut guard, panel);
        if pane.tabs.len() <= 1 {
            return Err(AtlasError::Validation(
                "cannot close the last remaining tab in a panel".to_owned(),
            ));
        }
        let pos = pane
            .tabs
            .iter()
            .position(|t| t.id == tab_id)
            .ok_or_else(|| AtlasError::NotFound {
                entity: "PanelTab".to_owned(),
                id: tab_id.to_string(),
            })?;
        pane.tabs.remove(pos);
        if pane.active_index >= pane.tabs.len() {
            pane.active_index = pane.tabs.len() - 1;
        }
        Ok(())
    }

    /// Switches the active tab index in `panel`.
    pub fn select_tab(&self, panel: PanelId, index: usize) -> AtlasResult<()> {
        let mut guard = self
            .inner
            .write()
            .map_err(|_| AtlasError::Internal("dual panel state lock poisoned".to_owned()))?;
        let pane = pane_mut(&mut guard, panel);
        if index >= pane.tabs.len() {
            return Err(AtlasError::Validation(format!(
                "tab index {index} out of bounds (panel has {} tabs)",
                pane.tabs.len()
            )));
        }
        pane.active_index = index;
        Ok(())
    }

    /// Returns the active directory path of `panel`.
    pub fn active_path(&self, panel: PanelId) -> AtlasResult<PathBuf> {
        let guard = self
            .inner
            .read()
            .map_err(|_| AtlasError::Internal("dual panel state lock poisoned".to_owned()))?;
        Ok(pane_ref(&guard, panel).active_tab().current_path.clone())
    }

    /// Returns a snapshot of all tabs and active selection for `panel`.
    pub fn snapshot(&self, panel: PanelId) -> AtlasResult<PanelSnapshot> {
        let guard = self
            .inner
            .read()
            .map_err(|_| AtlasError::Internal("dual panel state lock poisoned".to_owned()))?;
        let pane = pane_ref(&guard, panel);
        Ok(PanelSnapshot {
            panel,
            tabs: pane.tabs.clone(),
            active_tab_index: pane.active_index,
        })
    }

    /// Moves selected paths from `from` panel into the active directory of the opposite panel.
    pub async fn move_between_panels(
        &self,
        from: PanelId,
        sources: &[PathBuf],
        conflict: ConflictPolicy,
    ) -> AtlasResult<BatchOperationProgress> {
        let target_panel = opposite_panel(from);
        let dest_dir = self.active_path(target_panel)?;
        self.service
            .batch_move(sources, &dest_dir, conflict, CancellationToken::new(), None)
            .await
    }
}

#[async_trait]
impl DualPanelController for DualPanelState {
    async fn navigate_panel(&self, panel: PanelId, path: &Path) -> AtlasResult<()> {
        let service = self.service.clone();
        let requested = path.to_path_buf();
        let resolved = tokio::task::spawn_blocking(move || {
            let resolved = service.resolve_path(&requested)?;
            let meta = std::fs::symlink_metadata(&resolved).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => AtlasError::NotFound {
                    entity: "Directory".to_owned(),
                    id: "path".to_owned(),
                },
                std::io::ErrorKind::PermissionDenied => {
                    AtlasError::PermissionDenied("access to target directory denied".to_owned())
                }
                _ => AtlasError::io("validating panel navigation path", e),
            })?;
            if !meta.is_dir() {
                return Err(AtlasError::Validation(
                    "panel navigation target must be a directory".to_owned(),
                ));
            }
            Ok(resolved)
        })
        .await
        .map_err(|e| AtlasError::Internal(format!("navigate_panel task failed: {e}")))??;

        let mut guard = self
            .inner
            .write()
            .map_err(|_| AtlasError::Internal("dual panel state lock poisoned".to_owned()))?;
        let active = pane_mut(&mut guard, panel).active_tab_mut();
        active.title = tab_title_for(&resolved);
        active.current_path = resolved;
        Ok(())
    }

    async fn copy_between_panels(
        &self,
        from: PanelId,
        sources: &[PathBuf],
        conflict: ConflictPolicy,
    ) -> AtlasResult<BatchOperationProgress> {
        let target_panel = opposite_panel(from);
        let dest_dir = self.active_path(target_panel)?;
        self.service
            .batch_copy(sources, &dest_dir, conflict, CancellationToken::new(), None)
            .await
    }
}

const fn opposite_panel(panel: PanelId) -> PanelId {
    match panel {
        PanelId::Left => PanelId::Right,
        PanelId::Right => PanelId::Left,
    }
}

fn pane_ref(inner: &DualPanelInner, panel: PanelId) -> &PaneState {
    match panel {
        PanelId::Left => &inner.left,
        PanelId::Right => &inner.right,
    }
}

fn pane_mut(inner: &mut DualPanelInner, panel: PanelId) -> &mut PaneState {
    match panel {
        PanelId::Left => &mut inner.left,
        PanelId::Right => &mut inner.right,
    }
}

fn tab_title_for(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}
