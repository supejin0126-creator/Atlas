//! Future Atlas Sync (spec.md Section 15), Future Local AI (spec.md Section 16),
//! and verified Extension Host (spec.md Section 14) integration stubs.

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use atlas_core::{AtlasError, AtlasResult};
use atlas_extensions::{
    ExtensionHost, ExtensionManifest, LocalAiCapability, HOST_EXTENSION_API_VERSION,
};

/// Status DTO describing the unimplemented Future Atlas Sync subsystem (spec.md Section 15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatusDto {
    /// Always `false` in v0.1.0 (spec.md 15).
    pub implemented: bool,
    /// Active sync provider name (`None` in v0.1.0).
    pub provider_name: Option<String>,
    /// Human-readable status explanation.
    pub message: String,
    /// Future capabilities designed for post-v0.1.0 without mandatory central servers.
    pub planned_capabilities: Vec<String>,
}

impl Default for SyncStatusDto {
    fn default() -> Self {
        Self {
            implemented: false,
            provider_name: None,
            message: "Atlas Sync is not implemented in v0.1.0 (Local-First; no mandatory central server)."
                .to_owned(),
            planned_capabilities: vec![
                "device_to_device_sync".to_owned(),
                "change_tracking".to_owned(),
                "conflict_detection".to_owned(),
                "conflict_resolution".to_owned(),
                "selective_sync".to_owned(),
                "encrypted_transport".to_owned(),
            ],
        }
    }
}

/// Optional future synchronization provider interface (spec.md Section 15 — stub in v0.1.0).
#[async_trait]
pub trait SyncProvider: Send + Sync {
    /// Returns current sync subsystem status.
    async fn status(&self) -> AtlasResult<SyncStatusDto>;
}

/// Default v0.1.0 Local-First no-op sync provider reporting disabled/unimplemented status.
#[derive(Debug, Default, Clone, Copy)]
pub struct DisabledSyncProvider;

#[async_trait]
impl SyncProvider for DisabledSyncProvider {
    async fn status(&self) -> AtlasResult<SyncStatusDto> {
        Ok(SyncStatusDto::default())
    }
}

/// Status DTO describing the unimplemented Future Local AI subsystem (spec.md Section 16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiStatusDto {
    /// Always `false` in v0.1.0 (spec.md 16).
    pub implemented: bool,
    /// Always `false` in v0.1.0 default config (spec.md 2.2 & 16.2).
    pub enabled: bool,
    /// Active local AI provider name (`None` in v0.1.0).
    pub provider_name: Option<String>,
    /// Human-readable AI-independence status explanation.
    pub message: String,
    /// Planned optional local-only capabilities (never requiring cloud AI APIs).
    pub planned_capabilities: Vec<String>,
}

impl AiStatusDto {
    /// Builds the v0.1.0 disabled AI status DTO.
    #[must_use]
    pub fn disabled() -> Self {
        let caps = [
            LocalAiCapability::DocumentClassification,
            LocalAiCapability::DocumentSummarization,
            LocalAiCapability::NaturalLanguageSearch,
            LocalAiCapability::LinkRecommendation,
            LocalAiCapability::SimilarResourceSearch,
            LocalAiCapability::OrganizationSuggestion,
        ]
        .into_iter()
        .filter_map(|c| serde_json::to_value(c).ok())
        .filter_map(|v| v.as_str().map(ToOwned::to_owned))
        .collect();

        Self {
            implemented: false,
            enabled: false,
            provider_name: None,
            message: "Atlas AI is disabled in v0.1.0; all core features operate 100% independently without cloud or local AI."
                .to_owned(),
            planned_capabilities: caps,
        }
    }
}

/// Thread-safe in-memory [`ExtensionHost`] enforcing spec.md Section 14.3 verification rules.
#[derive(Debug, Clone, Default)]
pub struct InMemoryExtensionHost {
    manifests: Arc<RwLock<Vec<ExtensionManifest>>>,
}

impl InMemoryExtensionHost {
    /// Creates an empty extension host.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl ExtensionHost for InMemoryExtensionHost {
    async fn register_manifest(&self, manifest: ExtensionManifest) -> AtlasResult<()> {
        manifest.verify_execution_policy(HOST_EXTENSION_API_VERSION)?;
        let mut guard = self.manifests.write().await;
        if guard.iter().any(|m| m.id == manifest.id) {
            return Err(AtlasError::AlreadyExists {
                entity: "Extension".to_owned(),
                id: manifest.id.to_string(),
            });
        }
        guard.push(manifest);
        Ok(())
    }

    async fn list_extensions(&self) -> AtlasResult<Vec<ExtensionManifest>> {
        Ok(self.manifests.read().await.clone())
    }
}
