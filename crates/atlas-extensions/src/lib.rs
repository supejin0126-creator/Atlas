//! Atlas Extensions — versioned plugin API, explicit permission boundaries, security
//! verification gates, and optional model-agnostic future local AI contracts
//! (spec.md Sections 14 and 16).
//!
//! Security & AI independence invariants:
//! - Arbitrary unverified code execution is strictly rejected (spec.md 14.3).
//! - All core Atlas features operate independently without any AI provider (spec.md 2.2 & 16.2).
//! - Future local AI output is explicitly tagged to distinguish it from user-authored data.

use std::collections::BTreeSet;
use std::path::Path;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use atlas_core::{
    AtlasError, AtlasResult, ExtensionId, Module, ModuleContext, ModuleDescriptor, ModuleHealth,
    ModuleId,
};

/// Current host extension API version.
pub const HOST_EXTENSION_API_VERSION: ApiVersion = ApiVersion {
    major: 0,
    minor: 1,
    patch: 0,
};

/// Semantic version for extension API compatibility checks (spec.md 14.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ApiVersion {
    /// Breaking API generation.
    pub major: u16,
    /// Backwards-compatible feature additions.
    pub minor: u16,
    /// Backwards-compatible fixes.
    pub patch: u16,
}

impl ApiVersion {
    /// Checks whether a plugin targeting `self` is compatible with `host`.
    ///
    /// For `0.x.y`, major and minor must match and `self.patch <= host.patch`.
    /// For `>= 1.0.0`, major must match and `self <= host`.
    #[must_use]
    pub const fn is_compatible_with(self, host: Self) -> bool {
        if host.major == 0 {
            self.major == 0 && self.minor == host.minor && self.patch <= host.patch
        } else {
            self.major == host.major
                && (self.minor < host.minor
                    || (self.minor == host.minor && self.patch <= host.patch))
        }
    }
}

/// Categories of Atlas extensions (spec.md 14.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionKind {
    /// File parser plugin.
    FileParser,
    /// File preview renderer plugin.
    FilePreview,
    /// New file format support plugin.
    FileFormatSupport,
    /// User-defined workflow extension.
    CustomFeature,
    /// Optional future local-only AI module (not implemented in v0.1.0).
    FutureLocalAi,
}

/// Granular permissions that must be explicitly granted to an extension (spec.md 14.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionPermission {
    /// Read file metadata (name, size, timestamps).
    ReadFileMetadata,
    /// Read file bytes/text for parsing or previewing.
    ReadFileContent,
    /// Render isolated preview output.
    RegisterPreview,
    /// Emit non-destructive link suggestions (cannot overwrite manual links).
    SuggestGraphLinks,
    /// Perform strictly local model inference (no cloud network access).
    LocalInferenceOnly,
}

/// Verified metadata manifest for a candidate extension (spec.md 14.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionManifest {
    /// Stable extension identifier.
    pub id: ExtensionId,
    /// Display name.
    pub name: String,
    /// Extension version string.
    pub version: String,
    /// Minimum required host extension API version.
    pub required_api_version: ApiVersion,
    /// Extension category.
    pub kind: ExtensionKind,
    /// Permissions declared by the extension.
    pub requested_permissions: BTreeSet<ExtensionPermission>,
    /// Permissions explicitly approved by the user.
    pub granted_permissions: BTreeSet<ExtensionPermission>,
    /// Whether cryptographic signature / integrity verification passed.
    pub security_verified: bool,
    /// MIT-compatible SPDX license identifier (spec.md 22).
    pub license: String,
}

impl ExtensionManifest {
    /// Enforces spec.md 14.3 compatibility, verification, and explicit permission boundaries.
    pub fn verify_execution_policy(&self, host_api: ApiVersion) -> AtlasResult<()> {
        if self.name.trim().is_empty() {
            return Err(AtlasError::Validation(
                "extension name must not be empty".to_owned(),
            ));
        }
        if !self.security_verified {
            return Err(AtlasError::PermissionDenied(
                "unverified extension cannot be loaded or executed (spec.md 14.3)".to_owned(),
            ));
        }
        if !self.required_api_version.is_compatible_with(host_api) {
            return Err(AtlasError::Validation(format!(
                "extension '{}' requires incompatible API version {}.{}.{} (host is {}.{}.{})",
                self.name,
                self.required_api_version.major,
                self.required_api_version.minor,
                self.required_api_version.patch,
                host_api.major,
                host_api.minor,
                host_api.patch
            )));
        }
        if !self
            .requested_permissions
            .is_subset(&self.granted_permissions)
        {
            return Err(AtlasError::PermissionDenied(format!(
                "extension '{}' requests permissions that have not been explicitly granted",
                self.name
            )));
        }
        if !is_mit_compatible_license(&self.license) {
            return Err(AtlasError::PermissionDenied(format!(
                "extension '{}' license '{}' is empty or incompatible with MIT (spec.md 22)",
                self.name, self.license
            )));
        }
        Ok(())
    }
}

/// Checks that an SPDX license expression is non-empty and offers at least one
/// non-copyleft (MIT-compatible) alternative per spec.md Section 22.
fn is_mit_compatible_license(license: &str) -> bool {
    let trimmed = license.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Evaluate top-level `OR` branches: if any branch has no strong/weak copyleft term, it is compatible.
    trimmed.split(" OR ").any(|branch| {
        let upper = branch.to_ascii_uppercase();
        !upper.contains("GPL") && !upper.contains("AGPL") && !upper.contains("LGPL")
    })
}

/// File parser plugin contract (spec.md 14.2).
#[async_trait]
pub trait ParserPlugin: Send + Sync {
    /// Returns the plugin's verified manifest.
    fn manifest(&self) -> &ExtensionManifest;

    /// Lowercase file extensions handled by this parser.
    fn supported_extensions(&self) -> &[String];

    /// Extracts plain text from `path` without mutating the source file.
    async fn parse_text(&self, path: &Path, max_bytes: u64) -> AtlasResult<String>;
}

/// Isolated file preview plugin contract (spec.md 14.2 & 17.1).
#[async_trait]
pub trait PreviewPlugin: Send + Sync {
    /// Returns the plugin's verified manifest.
    fn manifest(&self) -> &ExtensionManifest;

    /// Returns true if this plugin can preview the given lowercase extension.
    fn supports_extension(&self, extension: &str) -> bool;

    /// Produces a safe, read-only UTF-8 preview representation (e.g. text or SVG/metadata JSON).
    async fn render_preview(&self, path: &Path, max_bytes: u64) -> AtlasResult<String>;
}

/// Future local AI capability categories (spec.md 16.1 — interface only in v0.1.0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalAiCapability {
    /// Document auto-classification.
    DocumentClassification,
    /// Document summarization.
    DocumentSummarization,
    /// Natural-language local search.
    NaturalLanguageSearch,
    /// Knowledge link recommendation.
    LinkRecommendation,
    /// Similar resource discovery.
    SimilarResourceSearch,
    /// Non-destructive file organization suggestions (requires explicit user approval).
    OrganizationSuggestion,
}

/// Provenance marker distinguishing AI-generated suggestions from user-authored data (spec.md 16.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiSuggestion<T> {
    /// Model-agnostic local provider identifier.
    pub provider_name: String,
    /// Capability that produced this suggestion.
    pub capability: LocalAiCapability,
    /// Explicit flag confirming this item is AI-generated rather than user-authored.
    pub ai_generated: bool,
    /// Suggested payload requiring explicit user acceptance before any data mutation.
    pub payload: T,
}

/// Optional, model-agnostic local AI provider contract (spec.md 16.2).
///
/// Never required for v0.1.0; must never mandate external cloud AI APIs or mutate
/// user files without explicit approval.
#[async_trait]
pub trait LocalAiProvider: Send + Sync {
    /// Provider display name.
    fn name(&self) -> &str;

    /// Capabilities offered locally by this provider.
    fn capabilities(&self) -> &[LocalAiCapability];

    /// Summarizes local text without sending data to any external server.
    async fn summarize_local(&self, text: &str) -> AtlasResult<AiSuggestion<String>>;
}

/// Extension host contract managing verified plugin registration and isolation.
#[async_trait]
pub trait ExtensionHost: Send + Sync {
    /// Registers a manifest after enforcing [`ExtensionManifest::verify_execution_policy`].
    async fn register_manifest(&self, manifest: ExtensionManifest) -> AtlasResult<()>;

    /// Lists all active extension manifests.
    async fn list_extensions(&self) -> AtlasResult<Vec<ExtensionManifest>>;
}

/// Atlas Extensions module implementation registered with [`atlas_core::ModuleRegistry`].
#[derive(Debug, Default)]
pub struct ExtensionsModule {
    ai_enabled: bool,
    running: bool,
}

impl ExtensionsModule {
    /// Creates a new uninitialized [`ExtensionsModule`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            ai_enabled: false,
            running: false,
        }
    }

    /// Returns whether optional future local AI hooks are enabled (false in v0.1.0 default).
    #[must_use]
    pub const fn ai_enabled(&self) -> bool {
        self.ai_enabled
    }
}

#[async_trait]
impl Module for ExtensionsModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: ModuleId::Extensions,
            name: "Atlas Extensions",
            version: env!("CARGO_PKG_VERSION"),
            description:
                "Versioned plugin API, permission boundaries, and future local AI contracts",
        }
    }

    async fn init(&mut self, ctx: ModuleContext) -> AtlasResult<()> {
        self.ai_enabled = ctx.config().ai_enabled;
        self.running = true;
        tracing::info!(
            ai_enabled = self.ai_enabled,
            "atlas-extensions module initialized"
        );
        Ok(())
    }

    async fn shutdown(&mut self) -> AtlasResult<()> {
        self.running = false;
        Ok(())
    }

    fn health_check(&self) -> ModuleHealth {
        if self.running {
            ModuleHealth::Running
        } else {
            ModuleHealth::Stopped
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atlas_core::{AppConfig, AppState};

    use super::*;

    fn sample_manifest() -> ExtensionManifest {
        let mut perms = BTreeSet::new();
        perms.insert(ExtensionPermission::ReadFileMetadata);
        perms.insert(ExtensionPermission::ReadFileContent);

        ExtensionManifest {
            id: ExtensionId::new(),
            name: "markdown-preview".to_owned(),
            version: "0.1.0".to_owned(),
            required_api_version: HOST_EXTENSION_API_VERSION,
            kind: ExtensionKind::FilePreview,
            requested_permissions: perms.clone(),
            granted_permissions: perms,
            security_verified: true,
            license: "MIT".to_owned(),
        }
    }

    #[test]
    fn extension_policy_rejects_unverified_incompatible_or_ungranted_plugins() {
        let valid = sample_manifest();
        assert!(valid
            .verify_execution_policy(HOST_EXTENSION_API_VERSION)
            .is_ok());

        let unverified = ExtensionManifest {
            security_verified: false,
            ..valid.clone()
        };
        assert!(matches!(
            unverified.verify_execution_policy(HOST_EXTENSION_API_VERSION),
            Err(AtlasError::PermissionDenied(_))
        ));

        let incompatible = ExtensionManifest {
            required_api_version: ApiVersion {
                major: 1,
                minor: 0,
                patch: 0,
            },
            ..valid.clone()
        };
        assert!(matches!(
            incompatible.verify_execution_policy(HOST_EXTENSION_API_VERSION),
            Err(AtlasError::Validation(_))
        ));

        let ungranted = ExtensionManifest {
            granted_permissions: BTreeSet::new(),
            ..valid.clone()
        };
        assert!(matches!(
            ungranted.verify_execution_policy(HOST_EXTENSION_API_VERSION),
            Err(AtlasError::PermissionDenied(_))
        ));

        let gpl_only = ExtensionManifest {
            license: "GPL-3.0-only".to_owned(),
            ..valid.clone()
        };
        assert!(matches!(
            gpl_only.verify_execution_policy(HOST_EXTENSION_API_VERSION),
            Err(AtlasError::PermissionDenied(_))
        ));

        let dual_mit = ExtensionManifest {
            license: "MIT OR Apache-2.0".to_owned(),
            ..valid
        };
        assert!(dual_mit
            .verify_execution_policy(HOST_EXTENSION_API_VERSION)
            .is_ok());
    }

    #[tokio::test]
    async fn extensions_module_lifecycle_runs_without_ai() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = AppConfig::for_data_dir(dir.path());
        assert!(!cfg.ai_enabled);
        let state = AppState::new(cfg).expect("state");
        state
            .register_module(Box::new(ExtensionsModule::new()))
            .await
            .expect("register");
        let results = state.start().await.expect("start");
        assert!(results[0].1.is_ok());
        assert_eq!(
            state.module_status(&ModuleId::Extensions).await,
            Some(ModuleHealth::Running)
        );
        state.shutdown(Duration::from_secs(1)).await.expect("stop");
        assert_eq!(
            state.module_status(&ModuleId::Extensions).await,
            Some(ModuleHealth::Stopped)
        );
    }
}
