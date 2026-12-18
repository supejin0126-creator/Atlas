//! Local filesystem discovery with platform-aware OS exclusions, Android user-scoped
//! directory enforcement, network-path policy filtering, and symlink cycle prevention
//! (spec.md 8.2, 8.3, 17.1).

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use atlas_core::{normalize_lexical, validate_within_root, AtlasError, AtlasResult, PlatformKind};

use crate::{FileDiscoverer, IndexingPolicy, IndexingScope};

/// Returns default protected OS directories excluded from automatic indexing (spec.md 8.2).
#[must_use]
pub fn default_protected_os_exclusions(platform: PlatformKind) -> Vec<PathBuf> {
    match platform {
        PlatformKind::Windows => vec![
            PathBuf::from(r"C:\Windows"),
            PathBuf::from(r"C:\Program Files"),
            PathBuf::from(r"C:\Program Files (x86)"),
            PathBuf::from(r"C:\ProgramData"),
            PathBuf::from(r"C:\$Recycle.Bin"),
            PathBuf::from(r"C:\System Volume Information"),
        ],
        PlatformKind::Linux => vec![
            PathBuf::from("/proc"),
            PathBuf::from("/sys"),
            PathBuf::from("/dev"),
            PathBuf::from("/run"),
            PathBuf::from("/boot"),
            PathBuf::from("/lost+found"),
        ],
        PlatformKind::Android => vec![
            PathBuf::from("/proc"),
            PathBuf::from("/sys"),
            PathBuf::from("/dev"),
            PathBuf::from("/system"),
            PathBuf::from("/vendor"),
            PathBuf::from("/apex"),
            PathBuf::from("/data/system"),
        ],
    }
}

/// Heuristic policy check identifying network drives / UNC shares (spec.md 8.2).
#[must_use]
pub fn is_network_path(path: &Path) -> bool {
    if let Some(Component::Prefix(prefix)) = path.components().next() {
        use std::path::Prefix;
        if matches!(prefix.kind(), Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _)) {
            return true;
        }
    }
    let s = path.to_string_lossy();
    if s.starts_with(r"\\") || s.starts_with("//") {
        return true;
    }
    if s.starts_with("/net/") || s.starts_with("/mnt/smb/") || s.starts_with("/mnt/nfs/") {
        return true;
    }
    false
}

/// Cross-platform local file discoverer enforcing exclusions, Android scope, and cycle safety.
#[derive(Debug, Clone)]
pub struct LocalFileDiscoverer {
    platform: PlatformKind,
    allowed_roots: Option<Vec<PathBuf>>,
    include_default_os_exclusions: bool,
}

impl Default for LocalFileDiscoverer {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalFileDiscoverer {
    /// Creates a discoverer for the current compiled platform with OS exclusions enabled.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            platform: PlatformKind::current(),
            allowed_roots: None,
            include_default_os_exclusions: true,
        }
    }

    /// Creates a discoverer targeting an explicit [`PlatformKind`] (useful for cross-platform tests).
    #[must_use]
    pub const fn for_platform(platform: PlatformKind) -> Self {
        Self {
            platform,
            allowed_roots: None,
            include_default_os_exclusions: true,
        }
    }

    /// Restricts discovery strictly to explicitly permitted user roots (mandatory for Android).
    pub fn with_allowed_roots(mut self, roots: Vec<PathBuf>) -> AtlasResult<Self> {
        if roots.is_empty() {
            return Err(AtlasError::Validation(
                "allowed_roots must contain at least one directory".to_owned(),
            ));
        }
        let mut normalized = Vec::with_capacity(roots.len());
        for root in roots {
            if root.as_os_str().is_empty() {
                return Err(AtlasError::Validation(
                    "allowed root path must not be empty".to_owned(),
                ));
            }
            normalized.push(normalize_lexical(&root)?);
        }
        self.allowed_roots = Some(normalized);
        Ok(self)
    }

    /// Toggles built-in protected OS path exclusions (enabled by default).
    #[must_use]
    pub const fn with_default_os_exclusions(mut self, enabled: bool) -> Self {
        self.include_default_os_exclusions = enabled;
        self
    }

    /// Returns the configured allowed roots, if any.
    #[must_use]
    pub fn allowed_roots(&self) -> Option<&[PathBuf]> {
        self.allowed_roots.as_deref()
    }

    /// Discovers eligible files with cooperative cancellation support.
    pub async fn discover_with_cancel(
        &self,
        roots: &[PathBuf],
        policy: &IndexingPolicy,
        cancel: CancellationToken,
    ) -> AtlasResult<Vec<PathBuf>> {
        policy.validate()?;
        let this = self.clone();
        let roots = roots.to_vec();
        let policy = policy.clone();

        tokio::task::spawn_blocking(move || this.discover_sync(&roots, &policy, &cancel))
            .await
            .map_err(|e| AtlasError::Internal(format!("file discovery task failed: {e}")))?
    }

    fn discover_sync(
        &self,
        roots: &[PathBuf],
        policy: &IndexingPolicy,
        cancel: &CancellationToken,
    ) -> AtlasResult<Vec<PathBuf>> {
        if policy.scope == IndexingScope::AndroidUserScoped && self.allowed_roots.is_none() {
            return Err(AtlasError::PermissionDenied(
                "AndroidUserScoped indexing requires explicitly permitted user roots (spec.md 8.2)"
                    .to_owned(),
            ));
        }

        let mut exclusions = policy.excluded_paths.clone();
        if self.include_default_os_exclusions {
            exclusions.extend(default_protected_os_exclusions(self.platform));
        }
        // Pre-normalize exclusions (both lexical and canonical where present) for reliable prefix match.
        let mut normalized_exclusions = Vec::with_capacity(exclusions.len() * 2);
        for ex in exclusions {
            if let Ok(norm) = normalize_lexical(&ex) {
                if let Ok(canon) = fs::canonicalize(&norm) {
                    normalized_exclusions.push(canon);
                }
                normalized_exclusions.push(norm);
            }
        }

        let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
        let mut stack: Vec<PathBuf> = Vec::new();

        for root in roots {
            if cancel.is_cancelled() {
                return Err(AtlasError::Cancelled("file discovery cancelled".to_owned()));
            }
            if root.as_os_str().is_empty() {
                return Err(AtlasError::Validation(
                    "discovery root path must not be empty".to_owned(),
                ));
            }
            if root.to_string_lossy().contains('\0') {
                return Err(AtlasError::PathViolation(
                    "discovery root contains NUL byte".to_owned(),
                ));
            }
            if policy.skip_network_drives && is_network_path(root) {
                continue;
            }

            let checked_root = if let Some(allowed) = &self.allowed_roots {
                let mut matched = None;
                for permitted in allowed {
                    if let Ok(valid) = validate_within_root(permitted, root) {
                        matched = Some(valid);
                        break;
                    }
                }
                matched.ok_or_else(|| {
                    AtlasError::PermissionDenied(
                        "requested indexing root is outside user-permitted directories (spec.md 8.2)"
                            .to_owned(),
                    )
                })?
            } else {
                normalize_lexical(root)?
            };

            if is_path_excluded(&checked_root, &normalized_exclusions) {
                continue;
            }

            let meta = match fs::symlink_metadata(&checked_root) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => continue,
                Err(e) => return Err(AtlasError::io("inspecting discovery root", e)),
            };

            if meta.file_type().is_symlink() && !policy.follow_symlinks {
                continue;
            }

            stack.push(checked_root);
        }

        let mut discovered: Vec<PathBuf> = Vec::new();
        let mut seen_files: HashSet<PathBuf> = HashSet::new();

        while let Some(current) = stack.pop() {
            if cancel.is_cancelled() {
                return Err(AtlasError::Cancelled("file discovery cancelled".to_owned()));
            }
            if policy.skip_network_drives && is_network_path(&current) {
                continue;
            }
            if is_path_excluded(&current, &normalized_exclusions) {
                continue;
            }

            let sym_meta = match fs::symlink_metadata(&current) {
                Ok(m) => m,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(AtlasError::io("inspecting entry during discovery", e)),
            };

            let is_symlink = sym_meta.file_type().is_symlink();
            if is_symlink && !policy.follow_symlinks {
                continue;
            }

            let eff_meta = if is_symlink {
                match fs::metadata(&current) {
                    Ok(m) => m,
                    Err(_) => continue, // Skip dangling or unreadable symlinks safely.
                }
            } else {
                sym_meta
            };

            // Enforce allowed_roots even if a symlink pointed outside user-permitted dirs.
            if let Some(allowed) = &self.allowed_roots {
                if !allowed
                    .iter()
                    .any(|permitted| validate_within_root(permitted, &current).is_ok())
                {
                    continue;
                }
            }

            if eff_meta.is_dir() {
                let canon_dir = match fs::canonicalize(&current) {
                    Ok(c) => c,
                    Err(_) => continue,
                };
                if is_path_excluded(&canon_dir, &normalized_exclusions) {
                    continue;
                }
                // Cycle prevention: never visit the same canonical directory twice!
                if !visited_dirs.insert(canon_dir) {
                    tracing::debug!("skipped cyclic or already-visited directory during discovery");
                    continue;
                }

                let read_dir = match fs::read_dir(&current) {
                    Ok(rd) => rd,
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound
                        ) =>
                    {
                        continue;
                    }
                    Err(e) => return Err(AtlasError::io("reading directory during discovery", e)),
                };

                for entry_res in read_dir {
                    if cancel.is_cancelled() {
                        return Err(AtlasError::Cancelled("file discovery cancelled".to_owned()));
                    }
                    let Ok(entry) = entry_res else { continue };
                    stack.push(entry.path());
                }
            } else if eff_meta.is_file() {
                let canonical_or_norm =
                    fs::canonicalize(&current).unwrap_or_else(|_| current.clone());
                if is_path_excluded(&canonical_or_norm, &normalized_exclusions) {
                    continue;
                }
                if seen_files.insert(canonical_or_norm) {
                    discovered.push(current);
                }
            }
        }

        discovered.sort();
        Ok(discovered)
    }
}

#[async_trait]
impl FileDiscoverer for LocalFileDiscoverer {
    async fn discover(
        &self,
        roots: &[PathBuf],
        policy: &IndexingPolicy,
    ) -> AtlasResult<Vec<PathBuf>> {
        self.discover_with_cancel(roots, policy, CancellationToken::new())
            .await
    }
}

fn is_path_excluded(candidate: &Path, exclusions: &[PathBuf]) -> bool {
    let norm = normalize_lexical(candidate).unwrap_or_else(|_| candidate.to_path_buf());
    exclusions
        .iter()
        .any(|ex| candidate.starts_with(ex) || norm.starts_with(ex))
}
