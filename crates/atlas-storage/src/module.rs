//! `atlas_core::Module` integration for Atlas Storage.

use async_trait::async_trait;

use atlas_core::{
    AtlasError, AtlasResult, Module, ModuleContext, ModuleDescriptor, ModuleHealth, ModuleId,
};

use crate::database::SqliteStorage;
use crate::traits::StorageBackend;

/// Atlas Storage module managing local SQLite bootstrap and lifecycle.
#[derive(Debug, Default)]
pub struct StorageModule {
    storage: Option<SqliteStorage>,
    use_in_memory: bool,
}

impl StorageModule {
    /// Creates a file-backed storage module using [`atlas_core::AppConfig::database_path`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            storage: None,
            use_in_memory: false,
        }
    }

    /// Creates an in-memory storage module for isolated testing.
    #[must_use]
    pub const fn in_memory() -> Self {
        Self {
            storage: None,
            use_in_memory: true,
        }
    }

    /// Creates a storage module sharing an existing [`SqliteStorage`] handle so only one
    /// SQLite connection holds the database file open (required for live Windows restore).
    #[must_use]
    pub const fn with_storage(storage: SqliteStorage) -> Self {
        Self {
            storage: Some(storage),
            use_in_memory: false,
        }
    }

    /// Returns a handle to the initialized [`SqliteStorage`], if running.
    #[must_use]
    pub fn storage(&self) -> Option<&SqliteStorage> {
        self.storage.as_ref()
    }
}

#[async_trait]
impl Module for StorageModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: ModuleId::Storage,
            name: "Atlas Storage",
            version: env!("CARGO_PKG_VERSION"),
            description: "Local SQLite database, metadata store, and content store",
        }
    }

    async fn init(&mut self, ctx: ModuleContext) -> AtlasResult<()> {
        let storage = if let Some(existing) = self.storage.clone() {
            existing
        } else {
            let db_path = ctx.config().database_path.clone();
            let use_in_memory = self.use_in_memory;
            tokio::task::spawn_blocking(move || {
                if use_in_memory {
                    SqliteStorage::open_in_memory()
                } else {
                    SqliteStorage::open(db_path)
                }
            })
            .await
            .map_err(|e| AtlasError::Internal(format!("storage open task failed: {e}")))??
        };

        storage.initialize().await?;
        let health = storage.health_check().await?;
        if !health.integrity_ok || !health.foreign_keys_enabled {
            return Err(AtlasError::Storage(
                "SQLite database failed post-bootstrap health verification".to_owned(),
            ));
        }

        self.storage = Some(storage);
        Ok(())
    }

    async fn shutdown(&mut self) -> AtlasResult<()> {
        self.storage = None;
        Ok(())
    }

    fn health_check(&self) -> ModuleHealth {
        if self.storage.is_some() {
            ModuleHealth::Running
        } else {
            ModuleHealth::Stopped
        }
    }
}
