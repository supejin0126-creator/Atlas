//! Common Atlas error types and panic/error boundary isolation helpers.

use std::any::Any;
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::id::ModuleId;

/// Result alias used across all Atlas crates.
pub type AtlasResult<T> = Result<T, AtlasError>;

/// Runtime health status for a registered Atlas module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ModuleHealth {
    /// Module is registered but not yet initialized.
    Uninitialized,
    /// Module initialized cleanly and is operational.
    Running,
    /// Module was explicitly disabled by the user or configuration.
    Disabled,
    /// Module is running with a non-fatal error condition.
    Degraded {
        /// Safe, non-sensitive diagnostic summary.
        last_error: String,
    },
    /// Module failed initialization or panicked and is isolated from other modules.
    Faulted {
        /// Safe, non-sensitive failure summary.
        reason: String,
    },
    /// Module has been shut down cleanly.
    Stopped,
}

/// Unified error taxonomy for Atlas modules and core services.
#[derive(Debug, Error)]
pub enum AtlasError {
    /// Invalid or inconsistent application configuration.
    #[error("configuration error: {0}")]
    Config(String),

    /// Requested module is not registered.
    #[error("module not found: {0}")]
    ModuleNotFound(ModuleId),

    /// Attempted to register a duplicate module identifier.
    #[error("module already registered: {0}")]
    ModuleAlreadyRegistered(ModuleId),

    /// Operation targeted a module that is currently disabled.
    #[error("module is disabled: {0}")]
    ModuleDisabled(ModuleId),

    /// Module failed during initialization.
    #[error("module '{module}' failed to initialize: {reason}")]
    ModuleInitFailed {
        /// Identifier of the failing module.
        module: ModuleId,
        /// Safe failure summary.
        reason: String,
    },

    /// Module panicked and was caught by the error boundary.
    #[error("module '{module}' panicked and was isolated: {reason}")]
    ModulePanic {
        /// Identifier of the panicked module.
        module: ModuleId,
        /// Safe panic message summary.
        reason: String,
    },

    /// A module operation returned a domain error.
    #[error("module '{module}' operation failed: {reason}")]
    ModuleOperationFailed {
        /// Identifier of the module.
        module: ModuleId,
        /// Safe failure summary.
        reason: String,
    },

    /// Database or local persistence failure.
    #[error("storage error: {0}")]
    Storage(String),

    /// Local filesystem I/O failure.
    #[error("i/o error ({context}): {source}")]
    Io {
        /// Context describing the operation (without leaking sensitive user content).
        context: String,
        /// Underlying OS I/O error.
        #[source]
        source: std::io::Error,
    },

    /// Path traversal, symlink escape, or invalid path structure detected.
    #[error("path security violation: {0}")]
    PathViolation(String),

    /// Missing operating system or extension permission.
    #[error("permission denied: {0}")]
    PermissionDenied(String),

    /// Destructive action attempted without explicit user consent.
    #[error("explicit user consent required for action: {action}")]
    ConsentRequired {
        /// Description of the destructive action requiring confirmation.
        action: String,
    },

    /// Input validation failure.
    #[error("validation error: {0}")]
    Validation(String),

    /// Requested domain entity does not exist.
    #[error("{entity} not found: {id}")]
    NotFound {
        /// Entity type name.
        entity: String,
        /// Identifier string.
        id: String,
    },

    /// Attempted to create an entity that already exists.
    #[error("{entity} already exists: {id}")]
    AlreadyExists {
        /// Entity type name.
        entity: String,
        /// Identifier string.
        id: String,
    },

    /// Cooperative cancellation was triggered.
    #[error("operation cancelled: {0}")]
    Cancelled(String),

    /// Operation exceeded configured CPU, memory, concurrency, or file-size limits.
    #[error("resource limit exceeded: {0}")]
    ResourceLimitExceeded(String),

    /// Unsupported file or audio format.
    #[error("unsupported format: {0}")]
    UnsupportedFormat(String),

    /// Unexpected internal invariant violation.
    #[error("internal error: {0}")]
    Internal(String),
}

impl AtlasError {
    /// Constructs an I/O error with non-sensitive operational context.
    #[must_use]
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}

/// Extracts a safe string message from a caught panic payload.
#[must_use]
pub fn panic_payload_message(payload: &(dyn Any + Send)) -> String {
    if let Some(msg) = payload.downcast_ref::<&str>() {
        (*msg).to_owned()
    } else if let Some(msg) = payload.downcast_ref::<String>() {
        msg.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

/// Executes a synchronous module closure inside a panic boundary.
///
/// Any panic inside `f` is converted into [`AtlasError::ModulePanic`] so a single
/// misbehaving module cannot crash the entire Atlas process.
pub fn isolate_sync<T, F>(module: &ModuleId, f: F) -> AtlasResult<T>
where
    F: FnOnce() -> AtlasResult<T>,
{
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(payload) => {
            let reason = panic_payload_message(payload.as_ref());
            tracing::error!(
                module = %module,
                "isolated synchronous panic inside module boundary"
            );
            Err(AtlasError::ModulePanic {
                module: module.clone(),
                reason,
            })
        }
    }
}

/// Executes an asynchronous module future inside an isolated Tokio task boundary.
///
/// Any panic across `.await` points is caught via [`tokio::task::JoinHandle`] and
/// converted into [`AtlasError::ModulePanic`].
pub async fn isolate_async<T, Fut>(module: &ModuleId, fut: Fut) -> AtlasResult<T>
where
    T: Send + 'static,
    Fut: Future<Output = AtlasResult<T>> + Send + 'static,
{
    match tokio::task::spawn(fut).await {
        Ok(result) => result,
        Err(join_err) => {
            let reason = if join_err.is_panic() {
                panic_payload_message(join_err.into_panic().as_ref())
            } else if join_err.is_cancelled() {
                "task was cancelled by runtime".to_owned()
            } else {
                join_err.to_string()
            };
            tracing::error!(
                module = %module,
                "isolated asynchronous panic or abort inside module boundary"
            );
            Err(AtlasError::ModulePanic {
                module: module.clone(),
                reason,
            })
        }
    }
}
