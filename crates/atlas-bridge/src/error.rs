//! Serializable IPC error type mapping [`AtlasError`] without leaking sensitive content.

use atlas_core::{AtlasError, ConsentToken};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Result alias for bridge command methods.
pub type ApiResult<T> = Result<T, ApiError>;

/// Structured JSON-serializable error returned across IPC boundaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    /// Stable machine-readable error code.
    pub code: String,
    /// User-safe, non-sensitive error message.
    pub message: String,
}

impl ApiError {
    /// Creates a new [`ApiError`].
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    /// Creates a `validation` error.
    #[must_use]
    pub fn validation(message: impl Into<String>) -> Self {
        Self::new("validation", message)
    }

    /// Creates a `consent_required` error.
    #[must_use]
    pub fn consent_required(action: &str) -> Self {
        Self::new(
            "consent_required",
            format!("explicit user confirmation is required for action: {action}"),
        )
    }
}

impl From<AtlasError> for ApiError {
    fn from(err: AtlasError) -> Self {
        let code = match &err {
            AtlasError::Config(_) => "config",
            AtlasError::ModuleNotFound(_) => "module_not_found",
            AtlasError::ModuleAlreadyRegistered(_) => "already_exists",
            AtlasError::ModuleDisabled(_) => "module_disabled",
            AtlasError::ModuleInitFailed { .. } => "module_init_failed",
            AtlasError::ModulePanic { .. } => "module_panic",
            AtlasError::ModuleOperationFailed { .. } => "module_operation_failed",
            AtlasError::Storage(_) => "storage",
            AtlasError::Io { .. } => "io",
            AtlasError::PathViolation(_) => "path_violation",
            AtlasError::PermissionDenied(_) => "permission_denied",
            AtlasError::ConsentRequired { .. } => "consent_required",
            AtlasError::Validation(_) => "validation",
            AtlasError::NotFound { .. } => "not_found",
            AtlasError::AlreadyExists { .. } => "already_exists",
            AtlasError::UnsupportedFormat(_) => "unsupported_format",
            AtlasError::Cancelled(_) => "cancelled",
            AtlasError::ResourceLimitExceeded(_) => "resource_limit_exceeded",
            AtlasError::Internal(_) => "internal",
        };
        Self {
            code: code.to_owned(),
            message: err.to_string(),
        }
    }
}

/// Parses a UUID string into `Uuid`, returning a clean `validation` [`ApiError`] on failure.
pub(crate) fn parse_uuid(raw: &str, field_name: &str) -> ApiResult<Uuid> {
    Uuid::parse_str(raw.trim())
        .map_err(|_| ApiError::validation(format!("invalid UUID for '{field_name}'")))
}

/// Builds a confirmed [`ConsentToken`] if `confirmed` is `true`, otherwise returns
/// `ApiError::consent_required(action)` (spec.md 2.4, 11.7, 12.9, 17.4).
pub(crate) fn require_consent(action: &str, confirmed: bool) -> ApiResult<ConsentToken> {
    if !confirmed {
        return Err(ApiError::consent_required(action));
    }
    Ok(ConsentToken::confirm(action)?)
}
