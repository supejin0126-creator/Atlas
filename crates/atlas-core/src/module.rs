//! Module contract and isolated lifecycle registry (spec.md Section 5.2 & 5.3).
//!
//! Each Atlas module implements [`Module`] and is managed by [`ModuleRegistry`].
//! Initialization, shutdown, enabling, and disabling are executed inside async
//! panic boundaries so a failing or panicking module is isolated as [`ModuleHealth::Faulted`]
//! and never disrupts unrelated modules.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

/// Default maximum time to wait for a single module's [`Module::shutdown`] before isolating it.
pub const DEFAULT_MODULE_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

use crate::config::AppConfig;
use crate::error::{panic_payload_message, AtlasError, AtlasResult, ModuleHealth};
use crate::events::{AtlasEvent, EventBus};
use crate::id::ModuleId;
use crate::scheduler::TaskScheduler;

/// Static metadata describing an Atlas module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleDescriptor {
    /// Stable module identifier.
    pub id: ModuleId,
    /// Human-readable display name.
    pub name: &'static str,
    /// Semantic version of the module.
    pub version: &'static str,
    /// Concise summary of module responsibility.
    pub description: &'static str,
}

/// Runtime context supplied to a module during [`Module::init`].
#[derive(Debug, Clone)]
pub struct ModuleContext {
    config: Arc<AppConfig>,
    events: EventBus,
    scheduler: TaskScheduler,
    cancel_token: CancellationToken,
}

impl ModuleContext {
    /// Creates a new module execution context.
    #[must_use]
    pub fn new(
        config: Arc<AppConfig>,
        events: EventBus,
        scheduler: TaskScheduler,
        cancel_token: CancellationToken,
    ) -> Self {
        Self {
            config,
            events,
            scheduler,
            cancel_token,
        }
    }

    /// Returns the shared application configuration.
    #[must_use]
    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    /// Returns a handle to the shared asynchronous event bus.
    #[must_use]
    pub fn events(&self) -> &EventBus {
        &self.events
    }

    /// Returns a handle to the shared bounded task scheduler.
    #[must_use]
    pub fn scheduler(&self) -> &TaskScheduler {
        &self.scheduler
    }

    /// Returns this module's cooperative cancellation token.
    #[must_use]
    pub fn cancel_token(&self) -> &CancellationToken {
        &self.cancel_token
    }
}

/// Core lifecycle interface implemented by every Atlas module.
#[async_trait]
pub trait Module: Send + Sync + 'static {
    /// Returns immutable metadata identifying this module.
    fn descriptor(&self) -> ModuleDescriptor;

    /// Initializes the module with the provided core context.
    async fn init(&mut self, ctx: ModuleContext) -> AtlasResult<()>;

    /// Gracefully releases resources and stops background work.
    async fn shutdown(&mut self) -> AtlasResult<()>;

    /// Reports the module's self-assessed health status.
    fn health_check(&self) -> ModuleHealth {
        ModuleHealth::Running
    }
}

struct RegisteredModule {
    descriptor: ModuleDescriptor,
    instance: Option<Box<dyn Module>>,
    health: ModuleHealth,
    enabled: bool,
    cancel_token: CancellationToken,
}

impl fmt::Debug for RegisteredModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisteredModule")
            .field("descriptor", &self.descriptor)
            .field("present", &self.instance.is_some())
            .field("health", &self.health)
            .field("enabled", &self.enabled)
            .finish()
    }
}

/// Ordered registry managing module lifecycle, enable/disable toggles, and failure isolation.
#[derive(Debug)]
pub struct ModuleRegistry {
    config: Arc<AppConfig>,
    events: EventBus,
    scheduler: TaskScheduler,
    root_cancel: CancellationToken,
    modules: Vec<RegisteredModule>,
    started: bool,
}

impl ModuleRegistry {
    /// Creates an empty module registry bound to core services.
    #[must_use]
    pub fn new(
        config: Arc<AppConfig>,
        events: EventBus,
        scheduler: TaskScheduler,
        root_cancel: CancellationToken,
    ) -> Self {
        Self {
            config,
            events,
            scheduler,
            root_cancel,
            modules: Vec::new(),
            started: false,
        }
    }

    /// Registers a module. Rejects duplicate [`ModuleId`] registrations.
    pub fn register(&mut self, module: Box<dyn Module>) -> AtlasResult<()> {
        let descriptor = module.descriptor();
        if self
            .modules
            .iter()
            .any(|m| m.descriptor.id == descriptor.id)
        {
            return Err(AtlasError::ModuleAlreadyRegistered(descriptor.id));
        }

        let cancel_token = self.root_cancel.child_token();
        self.modules.push(RegisteredModule {
            descriptor,
            instance: Some(module),
            health: ModuleHealth::Uninitialized,
            enabled: true,
            cancel_token,
        });
        Ok(())
    }

    /// Returns the number of registered modules.
    #[must_use]
    pub fn len(&self) -> usize {
        self.modules.len()
    }

    /// Returns true if no modules have been registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.modules.is_empty()
    }

    /// Initializes all enabled modules in registration order with strict failure isolation.
    ///
    /// A failure or panic in one module marks that module [`ModuleHealth::Faulted`] and
    /// does not prevent subsequent modules from initializing.
    pub async fn init_all(&mut self) -> Vec<(ModuleId, AtlasResult<()>)> {
        self.started = true;
        let ids: Vec<ModuleId> = self
            .modules
            .iter()
            .map(|m| m.descriptor.id.clone())
            .collect();
        let mut results = Vec::with_capacity(ids.len());

        for id in ids {
            let is_enabled = self
                .modules
                .iter()
                .find(|m| m.descriptor.id == id)
                .is_some_and(|m| m.enabled);
            if !is_enabled {
                continue;
            }
            let res = self.init_module(&id).await;
            results.push((id, res));
        }

        results
    }

    /// Initializes a single registered module inside a panic/error boundary.
    pub async fn init_module(&mut self, id: &ModuleId) -> AtlasResult<()> {
        let idx = self.find_index(id)?;
        if !self.modules[idx].enabled {
            return Err(AtlasError::ModuleDisabled(id.clone()));
        }
        if matches!(self.modules[idx].health, ModuleHealth::Running) {
            return Ok(());
        }

        let Some(mut instance) = self.modules[idx].instance.take() else {
            let reason = "module instance unavailable after prior panic".to_owned();
            self.set_health(
                idx,
                ModuleHealth::Faulted {
                    reason: reason.clone(),
                },
            );
            return Err(AtlasError::ModuleInitFailed {
                module: id.clone(),
                reason,
            });
        };

        // Issue a fresh module-scoped cancellation token in case of re-enable.
        let token = self.root_cancel.child_token();
        self.modules[idx].cancel_token = token.clone();
        let ctx = ModuleContext::new(
            Arc::clone(&self.config),
            self.events.clone(),
            self.scheduler.clone(),
            token,
        );

        let join_res = tokio::spawn(async move {
            let res = instance.init(ctx).await;
            let health = if res.is_ok() {
                Some(instance.health_check())
            } else {
                None
            };
            (instance, res, health)
        })
        .await;

        match join_res {
            Ok((instance, Ok(()), reported)) => {
                self.modules[idx].instance = Some(instance);
                self.set_health(idx, reported.unwrap_or(ModuleHealth::Running));
                tracing::info!(module = %id, "module initialized");
                Ok(())
            }
            Ok((instance, Err(err), _)) => {
                let reason = err.to_string();
                self.modules[idx].instance = Some(instance);
                self.set_health(
                    idx,
                    ModuleHealth::Faulted {
                        reason: reason.clone(),
                    },
                );
                tracing::error!(module = %id, "module initialization failed and isolated");
                Err(AtlasError::ModuleInitFailed {
                    module: id.clone(),
                    reason,
                })
            }
            Err(join_err) => {
                let reason = if join_err.is_panic() {
                    panic_payload_message(join_err.into_panic().as_ref())
                } else {
                    join_err.to_string()
                };
                self.set_health(
                    idx,
                    ModuleHealth::Faulted {
                        reason: reason.clone(),
                    },
                );
                tracing::error!(module = %id, "module panicked during init and was isolated");
                Err(AtlasError::ModulePanic {
                    module: id.clone(),
                    reason,
                })
            }
        }
    }

    /// Shuts down all running modules in reverse registration order with failure isolation.
    pub async fn shutdown_all(&mut self) -> Vec<(ModuleId, AtlasResult<()>)> {
        self.started = false;
        let ids: Vec<ModuleId> = self
            .modules
            .iter()
            .rev()
            .map(|m| m.descriptor.id.clone())
            .collect();
        let mut results = Vec::with_capacity(ids.len());

        for id in ids {
            let res = self.shutdown_module(&id).await;
            results.push((id, res));
        }
        results
    }

    /// Shuts down a single module cleanly inside a panic/error boundary.
    pub async fn shutdown_module(&mut self, id: &ModuleId) -> AtlasResult<()> {
        let idx = self.find_index(id)?;
        self.modules[idx].cancel_token.cancel();

        let should_call_shutdown = matches!(
            self.modules[idx].health,
            ModuleHealth::Running | ModuleHealth::Degraded { .. }
        );
        if !should_call_shutdown {
            if self.modules[idx].enabled {
                self.set_health(idx, ModuleHealth::Stopped);
            }
            return Ok(());
        }

        let Some(mut instance) = self.modules[idx].instance.take() else {
            self.set_health(idx, ModuleHealth::Stopped);
            return Ok(());
        };

        let mut handle = tokio::spawn(async move {
            let res = instance.shutdown().await;
            (instance, res)
        });

        let join_res =
            match tokio::time::timeout(DEFAULT_MODULE_SHUTDOWN_TIMEOUT, &mut handle).await {
                Ok(res) => res,
                Err(_) => {
                    handle.abort();
                    let _ = handle.await;
                    let reason = format!(
                        "module shutdown timed out after {}ms",
                        DEFAULT_MODULE_SHUTDOWN_TIMEOUT.as_millis()
                    );
                    self.set_health(
                        idx,
                        ModuleHealth::Faulted {
                            reason: reason.clone(),
                        },
                    );
                    tracing::error!(module = %id, "module shutdown timed out and was isolated");
                    return Err(AtlasError::ModuleOperationFailed {
                        module: id.clone(),
                        reason,
                    });
                }
            };

        match join_res {
            Ok((instance, Ok(()))) => {
                self.modules[idx].instance = Some(instance);
                let next_state = if self.modules[idx].enabled {
                    ModuleHealth::Stopped
                } else {
                    ModuleHealth::Disabled
                };
                self.set_health(idx, next_state);
                tracing::info!(module = %id, "module shut down");
                Ok(())
            }
            Ok((instance, Err(err))) => {
                let reason = err.to_string();
                self.modules[idx].instance = Some(instance);
                self.set_health(
                    idx,
                    ModuleHealth::Faulted {
                        reason: reason.clone(),
                    },
                );
                tracing::error!(module = %id, "module shutdown returned error");
                Err(AtlasError::ModuleOperationFailed {
                    module: id.clone(),
                    reason,
                })
            }
            Err(join_err) => {
                let reason = if join_err.is_panic() {
                    panic_payload_message(join_err.into_panic().as_ref())
                } else {
                    join_err.to_string()
                };
                self.set_health(
                    idx,
                    ModuleHealth::Faulted {
                        reason: reason.clone(),
                    },
                );
                tracing::error!(module = %id, "module panicked during shutdown and was isolated");
                Err(AtlasError::ModulePanic {
                    module: id.clone(),
                    reason,
                })
            }
        }
    }

    /// Disables a module: cancels its token, shuts it down if running, and marks it disabled.
    pub async fn disable(&mut self, id: &ModuleId) -> AtlasResult<()> {
        let idx = self.find_index(id)?;
        self.modules[idx].enabled = false;
        let res = self.shutdown_module(id).await;
        if res.is_ok() {
            self.set_health(idx, ModuleHealth::Disabled);
        }
        res
    }

    /// Enables a previously disabled module and initializes it if the application is running.
    pub async fn enable(&mut self, id: &ModuleId) -> AtlasResult<()> {
        let idx = self.find_index(id)?;
        self.modules[idx].enabled = true;
        if self.started {
            self.init_module(id).await
        } else {
            self.set_health(idx, ModuleHealth::Uninitialized);
            Ok(())
        }
    }

    /// Returns whether the module is enabled.
    #[must_use]
    pub fn is_enabled(&self, id: &ModuleId) -> bool {
        self.modules
            .iter()
            .find(|m| &m.descriptor.id == id)
            .is_some_and(|m| m.enabled)
    }

    /// Returns the current health status of a module.
    #[must_use]
    pub fn status(&self, id: &ModuleId) -> Option<ModuleHealth> {
        self.modules
            .iter()
            .find(|m| &m.descriptor.id == id)
            .map(|m| m.health.clone())
    }

    /// Lists all registered modules with their current health statuses.
    #[must_use]
    pub fn list_statuses(&self) -> Vec<(ModuleId, ModuleHealth)> {
        self.modules
            .iter()
            .map(|m| (m.descriptor.id.clone(), m.health.clone()))
            .collect()
    }

    fn find_index(&self, id: &ModuleId) -> AtlasResult<usize> {
        self.modules
            .iter()
            .position(|m| &m.descriptor.id == id)
            .ok_or_else(|| AtlasError::ModuleNotFound(id.clone()))
    }

    fn set_health(&mut self, idx: usize, health: ModuleHealth) {
        let module_id = self.modules[idx].descriptor.id.clone();
        self.modules[idx].health = health.clone();
        self.events.publish(
            ModuleId::Core,
            AtlasEvent::ModuleStateChanged {
                module: module_id,
                health,
            },
        );
    }
}
