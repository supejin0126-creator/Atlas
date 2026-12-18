//! Top-level application state orchestrating configuration, events, scheduler, and modules.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::config::AppConfig;
use crate::error::{AtlasError, AtlasResult, ModuleHealth};
use crate::events::{AtlasEvent, EventBus};
use crate::id::ModuleId;
use crate::module::{Module, ModuleRegistry};
use crate::scheduler::TaskScheduler;

/// Lifecycle phase of the Atlas application runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppLifecycleState {
    /// Constructed but modules not yet started.
    Created,
    /// Initializing registered modules.
    Starting,
    /// Operational and serving requests/events.
    Running,
    /// Cancelling background tasks and shutting down modules.
    ShuttingDown,
    /// Cleanly stopped.
    Stopped,
}

/// Shared application state coordinating all Atlas Core subsystems.
#[derive(Debug, Clone)]
pub struct AppState {
    config: Arc<AppConfig>,
    events: EventBus,
    scheduler: TaskScheduler,
    registry: Arc<Mutex<ModuleRegistry>>,
    lifecycle: Arc<RwLock<AppLifecycleState>>,
    shutdown_token: CancellationToken,
}

impl AppState {
    /// Validates `config` and constructs a new [`AppState`].
    pub fn new(config: AppConfig) -> AtlasResult<Self> {
        config.validate()?;
        let config = Arc::new(config);
        let events = EventBus::default();
        let shutdown_token = CancellationToken::new();
        let scheduler = TaskScheduler::new(
            config.resource_limits.max_concurrent_tasks,
            shutdown_token.child_token(),
        );
        let registry = ModuleRegistry::new(
            Arc::clone(&config),
            events.clone(),
            scheduler.clone(),
            shutdown_token.child_token(),
        );

        Ok(Self {
            config,
            events,
            scheduler,
            registry: Arc::new(Mutex::new(registry)),
            lifecycle: Arc::new(RwLock::new(AppLifecycleState::Created)),
            shutdown_token,
        })
    }

    /// Returns a reference to the immutable validated configuration.
    #[must_use]
    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    /// Returns the shared event bus.
    #[must_use]
    pub fn events(&self) -> &EventBus {
        &self.events
    }

    /// Returns the shared bounded task scheduler.
    #[must_use]
    pub fn scheduler(&self) -> &TaskScheduler {
        &self.scheduler
    }

    /// Returns the current application lifecycle state.
    #[must_use]
    pub fn lifecycle_state(&self) -> AppLifecycleState {
        self.lifecycle
            .read()
            .map(|g| *g)
            .unwrap_or(AppLifecycleState::Stopped)
    }

    /// Registers a module before or during runtime.
    pub async fn register_module(&self, module: Box<dyn Module>) -> AtlasResult<()> {
        let mut registry = self.registry.lock().await;
        registry.register(module)
    }

    /// Starts all enabled modules with failure isolation and publishes [`AtlasEvent::AppStarted`].
    pub async fn start(&self) -> AtlasResult<Vec<(ModuleId, AtlasResult<()>)>> {
        self.set_lifecycle(AppLifecycleState::Starting)?;
        let results = {
            let mut registry = self.registry.lock().await;
            registry.init_all().await
        };
        self.set_lifecycle(AppLifecycleState::Running)?;
        self.events.publish(ModuleId::Core, AtlasEvent::AppStarted);
        Ok(results)
    }

    /// Disables a single module without disrupting other modules.
    pub async fn disable_module(&self, id: &ModuleId) -> AtlasResult<()> {
        let mut registry = self.registry.lock().await;
        registry.disable(id).await
    }

    /// Enables a single module (and initializes it if the app is running).
    pub async fn enable_module(&self, id: &ModuleId) -> AtlasResult<()> {
        let mut registry = self.registry.lock().await;
        registry.enable(id).await
    }

    /// Returns health snapshots for all registered modules.
    pub async fn module_statuses(&self) -> Vec<(ModuleId, ModuleHealth)> {
        let registry = self.registry.lock().await;
        registry.list_statuses()
    }

    /// Returns the health status of a single module.
    pub async fn module_status(&self, id: &ModuleId) -> Option<ModuleHealth> {
        let registry = self.registry.lock().await;
        registry.status(id)
    }

    /// Gracefully shuts down background tasks and all modules in reverse order.
    pub async fn shutdown(
        &self,
        timeout: Duration,
    ) -> AtlasResult<Vec<(ModuleId, AtlasResult<()>)>> {
        self.set_lifecycle(AppLifecycleState::ShuttingDown)?;
        self.events
            .publish(ModuleId::Core, AtlasEvent::AppShuttingDown);
        self.shutdown_token.cancel();
        self.scheduler.shutdown(timeout).await;
        let results = {
            let mut registry = self.registry.lock().await;
            registry.shutdown_all().await
        };
        self.set_lifecycle(AppLifecycleState::Stopped)?;
        Ok(results)
    }

    fn set_lifecycle(&self, state: AppLifecycleState) -> AtlasResult<()> {
        let mut guard = self
            .lifecycle
            .write()
            .map_err(|_| AtlasError::Internal("lifecycle lock poisoned".to_owned()))?;
        *guard = state;
        Ok(())
    }
}
