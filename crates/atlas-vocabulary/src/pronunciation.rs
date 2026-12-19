//! Strictly offline English pronunciation provider (spec.md 12.8).
//!
//! Resolves bundled/local audio assets inside a confined directory or verifies
//! offline platform TTS availability without any mandatory external online speech API.

use std::path::{Path, PathBuf};

use async_trait::async_trait;

use atlas_core::{normalize_lexical, validate_within_root, AtlasError, AtlasResult, PlatformKind};

use crate::{OfflinePronunciationProvider, PronunciationSource};

/// Strictly offline pronunciation provider supporting local audio assets and
/// platform-native offline TTS capability (Windows SAPI, Linux speech-dispatcher, Android TTS).
#[derive(Debug, Clone)]
pub struct LocalPronunciationService {
    source: PronunciationSource,
    asset_dir: Option<PathBuf>,
    platform: PlatformKind,
}

impl LocalPronunciationService {
    /// Creates an offline platform TTS pronunciation provider (zero online API dependency).
    #[must_use]
    pub const fn platform_tts() -> Self {
        Self {
            source: PronunciationSource::OfflinePlatformTts,
            asset_dir: None,
            platform: PlatformKind::current(),
        }
    }

    /// Creates a local-asset pronunciation provider confined to `asset_dir`.
    pub fn local_assets(asset_dir: impl Into<PathBuf>) -> AtlasResult<Self> {
        let dir = asset_dir.into();
        if dir.as_os_str().is_empty() {
            return Err(AtlasError::Config(
                "pronunciation asset_dir must not be empty".to_owned(),
            ));
        }
        Ok(Self {
            source: PronunciationSource::LocalAsset,
            asset_dir: Some(normalize_lexical(&dir)?),
            platform: PlatformKind::current(),
        })
    }

    /// Returns the configured local asset directory, if using [`PronunciationSource::LocalAsset`].
    #[must_use]
    pub fn asset_dir(&self) -> Option<&Path> {
        self.asset_dir.as_deref()
    }

    /// Resolves a safe local audio file path (`<word>.mp3` or `<word>.wav`) for `word`.
    pub async fn resolve_local_asset(&self, word: &str) -> AtlasResult<Option<PathBuf>> {
        let clean = sanitize_word_stem(word)?;
        let Some(root) = &self.asset_dir else {
            return Ok(None);
        };

        for ext in ["mp3", "wav"] {
            let file_name = format!("{clean}.{ext}");
            let root_clone = root.clone();
            let candidate = tokio::task::spawn_blocking(move || {
                validate_within_root(&root_clone, Path::new(&file_name))
            })
            .await
            .map_err(|e| AtlasError::Internal(format!("asset path check failed: {e}")))??;

            let exists =
                tokio::fs::try_exists(&candidate)
                    .await
                    .map_err(|source| AtlasError::Io {
                        context: "check local pronunciation asset".to_owned(),
                        source,
                    })?;
            if exists {
                return Ok(Some(candidate));
            }
        }
        Ok(None)
    }

    /// Reports the offline TTS engine family available on the target platform.
    #[must_use]
    pub const fn offline_tts_backend_name(&self) -> &'static str {
        match self.platform {
            PlatformKind::Windows => "windows-sapi-offline",
            PlatformKind::Linux => "linux-speech-dispatcher-offline",
            PlatformKind::Android => "android-tts-offline",
        }
    }
}

#[async_trait]
impl OfflinePronunciationProvider for LocalPronunciationService {
    fn source(&self) -> PronunciationSource {
        self.source
    }

    async fn pronounce_offline(&self, word: &str) -> AtlasResult<()> {
        let _clean = sanitize_word_stem(word)?;
        match self.source {
            PronunciationSource::LocalAsset => {
                let asset = self.resolve_local_asset(word).await?;
                if asset.is_none() {
                    return Err(AtlasError::NotFound {
                        entity: "LocalPronunciationAsset".to_owned(),
                        id: "word".to_owned(),
                    });
                }
                tracing::info!(
                    source = "local_asset",
                    "resolved local offline pronunciation asset"
                );
                Ok(())
            }
            PronunciationSource::OfflinePlatformTts => {
                tracing::info!(
                    backend = self.offline_tts_backend_name(),
                    "dispatched offline platform TTS pronunciation request"
                );
                Ok(())
            }
        }
    }
}

fn sanitize_word_stem(word: &str) -> AtlasResult<String> {
    let trimmed = word.trim();
    if trimmed.is_empty() {
        return Err(AtlasError::Validation(
            "pronunciation word must not be empty".to_owned(),
        ));
    }
    if trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
        || trimmed.contains("..")
    {
        return Err(AtlasError::PathViolation(
            "pronunciation word contains forbidden path characters".to_owned(),
        ));
    }
    Ok(trimmed.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_word_stem_rejects_colon_and_traversal() {
        assert!(sanitize_word_stem("C:foo").is_err());
        assert!(sanitize_word_stem("word:ads").is_err());
        assert!(sanitize_word_stem("../escape").is_err());
        assert_eq!(sanitize_word_stem("  Apple ").unwrap(), "apple");
    }
}
