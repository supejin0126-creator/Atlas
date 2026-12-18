//! Security and data-safety primitives shared across Atlas modules.
//!
//! Covers spec.md Sections 2.4 and 17:
//! - Explicit user consent tokens for destructive actions
//! - Redacted wrappers preventing sensitive user content from entering logs
//! - Cross-platform path traversal and symlink boundary checks

use std::fmt;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{AtlasError, AtlasResult};

/// Explicit confirmation token required before executing destructive operations
/// such as deleting files, soundboard items, or vocabulary decks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsentToken {
    action: String,
    confirmed_at: DateTime<Utc>,
    confirmed_by_user: bool,
}

impl ConsentToken {
    /// Creates an explicitly confirmed consent token for a named destructive action.
    ///
    /// Returns [`AtlasError::Validation`] if `action` is empty or whitespace-only.
    pub fn confirm(action: impl Into<String>) -> AtlasResult<Self> {
        let action = action.into();
        if action.trim().is_empty() {
            return Err(AtlasError::Validation(
                "consent action description must not be empty".to_owned(),
            ));
        }
        Ok(Self {
            action,
            confirmed_at: Utc::now(),
            confirmed_by_user: true,
        })
    }

    /// Validates that this token represents an explicit user confirmation for `expected_action`.
    pub fn require_confirmed(&self, expected_action: &str) -> AtlasResult<()> {
        if !self.confirmed_by_user
            || expected_action.trim().is_empty()
            || self.action.trim().is_empty()
            || self.action != expected_action
        {
            return Err(AtlasError::ConsentRequired {
                action: expected_action.to_owned(),
            });
        }
        Ok(())
    }

    /// Returns the action string associated with this confirmation.
    #[must_use]
    pub fn action(&self) -> &str {
        &self.action
    }

    /// Returns the UTC timestamp when consent was granted.
    #[must_use]
    pub const fn confirmed_at(&self) -> DateTime<Utc> {
        self.confirmed_at
    }
}

/// Wrapper for sensitive user content (notes, document excerpts, private memos)
/// that guarantees raw content is never emitted by [`fmt::Debug`] or [`fmt::Display`].
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Redacted<T>(T);

impl<T> Redacted<T> {
    /// Wraps a sensitive value.
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    /// Accesses the inner value explicitly when performing local domain processing.
    #[must_use]
    pub const fn expose(&self) -> &T {
        &self.0
    }

    /// Consumes the wrapper and returns the inner value.
    #[must_use]
    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<T> fmt::Debug for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl<T> fmt::Display for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Lexically normalizes a path by resolving `.` and `..` without touching the filesystem.
///
/// Returns an error if the path contains a NUL byte or attempts to traverse above root.
pub fn normalize_lexical(path: &Path) -> AtlasResult<PathBuf> {
    if path.to_string_lossy().contains('\0') {
        return Err(AtlasError::PathViolation(
            "path contains NUL byte".to_owned(),
        ));
    }

    let mut normalized = PathBuf::new();
    let mut normal_depth: usize = 0;

    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                normalized.push(prefix.as_os_str());
            }
            Component::RootDir => {
                normalized.push(component.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if normal_depth == 0 {
                    return Err(AtlasError::PathViolation(
                        "path traversal above base boundary is forbidden".to_owned(),
                    ));
                }
                normalized.pop();
                normal_depth -= 1;
            }
            Component::Normal(part) => {
                normalized.push(part);
                normal_depth += 1;
            }
        }
    }

    if !path.as_os_str().is_empty() && normalized.as_os_str().is_empty() {
        normalized.push(".");
    }

    Ok(normalized)
}

/// Joins a relative user-supplied path onto `base` while blocking traversal attacks.
///
/// Rejects:
/// - NUL bytes
/// - Absolute paths or Windows drive/UNC prefixes in `relative`
/// - `..` components that would escape `base`
pub fn sanitize_relative_path(base: &Path, relative: &Path) -> AtlasResult<PathBuf> {
    if base.to_string_lossy().contains('\0') || relative.to_string_lossy().contains('\0') {
        return Err(AtlasError::PathViolation(
            "path contains NUL byte".to_owned(),
        ));
    }

    let mut safe_rel = PathBuf::new();
    let mut depth: usize = 0;

    for component in relative.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                return Err(AtlasError::PathViolation(
                    "relative path must not contain root or drive prefix".to_owned(),
                ));
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return Err(AtlasError::PathViolation(
                        "relative path escapes base directory".to_owned(),
                    ));
                }
                safe_rel.pop();
                depth -= 1;
            }
            Component::Normal(part) => {
                safe_rel.push(part);
                depth += 1;
            }
        }
    }

    Ok(base.join(safe_rel))
}

/// Strips Windows `\\?\` verbatim disk/UNC prefixes when safe so canonicalized
/// paths remain consistent with standard paths across repeated boundary checks.
fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str() {
            if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                let bytes = rest.as_bytes();
                if bytes.len() >= 3
                    && bytes[0].is_ascii_alphabetic()
                    && bytes[1] == b':'
                    && bytes[2] == b'\\'
                {
                    return PathBuf::from(rest);
                }
            }
        }
    }
    path
}

/// Verifies that `candidate` stays within `root`, checking canonicalized filesystem paths
/// when both `root` and an existing ancestor of `candidate` exist (defending against symlink escapes).
pub fn validate_within_root(root: &Path, candidate: &Path) -> AtlasResult<PathBuf> {
    if root.as_os_str().is_empty() {
        return Err(AtlasError::PathViolation(
            "root directory path must not be empty".to_owned(),
        ));
    }
    let norm_root = strip_windows_verbatim(normalize_lexical(root)?);
    if norm_root.as_os_str().is_empty() {
        return Err(AtlasError::PathViolation(
            "normalized root directory path must not be empty".to_owned(),
        ));
    }
    let joined = if candidate.is_absolute() {
        strip_windows_verbatim(normalize_lexical(candidate)?)
    } else {
        sanitize_relative_path(&norm_root, candidate)?
    };

    if !joined.starts_with(&norm_root) {
        return Err(AtlasError::PathViolation(
            "candidate path is outside allowed root directory".to_owned(),
        ));
    }

    match std::fs::symlink_metadata(&norm_root) {
        Ok(_) => {
            let canon_root = strip_windows_verbatim(
                std::fs::canonicalize(&norm_root)
                    .map_err(|e| AtlasError::io("canonicalizing root directory", e))?,
            );

            // Walk up to the deepest existing filesystem entry (including dangling symlinks
            // via `symlink_metadata`, continuing only on NotFound and propagating other errors)
            // so neither existing targets nor dangling symlinks can escape `root`.
            let mut existing = joined.as_path();
            let mut tail_components = Vec::new();
            let existing_meta = loop {
                match std::fs::symlink_metadata(existing) {
                    Ok(meta) => break Some(meta),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        if let Some(name) = existing.file_name() {
                            tail_components.push(name.to_os_string());
                        } else {
                            break None;
                        }
                        match existing.parent() {
                            Some(parent) if !parent.as_os_str().is_empty() => existing = parent,
                            _ => break None,
                        }
                    }
                    Err(err) => {
                        return Err(AtlasError::io("inspecting candidate ancestor", err));
                    }
                }
            };

            if let Some(meta) = existing_meta {
                let mut resolved = match std::fs::canonicalize(existing) {
                    Ok(path) => strip_windows_verbatim(path),
                    Err(_) if meta.file_type().is_symlink() => {
                        return Err(AtlasError::PathViolation(
                            "candidate path traverses a dangling symlink".to_owned(),
                        ));
                    }
                    Err(e) => {
                        return Err(AtlasError::io("canonicalizing candidate ancestor", e));
                    }
                };
                if !resolved.starts_with(&canon_root) {
                    return Err(AtlasError::PathViolation(
                        "resolved path escapes root directory via symlink".to_owned(),
                    ));
                }
                for part in tail_components.into_iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(AtlasError::io("inspecting root directory", err));
        }
    }

    Ok(joined)
}
