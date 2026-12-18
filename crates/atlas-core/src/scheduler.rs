//! Bounded asynchronous task scheduler with cooperative cancellation and progress tracking.
//!
//! Enforces spec.md Sections 2.4, 8.5, and 18.1:
//! - Concurrency limit via Tokio semaphore
//! - Per-task and global cooperative cancellation tokens
//! - Progress reporting and graceful shutdown with timeout
//! - Panic isolation so a failing background task never crashes Atlas

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::error::{panic_payload_message, AtlasError, AtlasResult};
use crate::id::{ModuleId, TaskId};

/// Lifecycle state of a scheduled background task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TaskState {
    /// Waiting for a concurrency permit.
    Queued,
    /// Actively executing.
    Running,
    /// Finished successfully.
    Completed,
    /// Cancelled before completion.
    Cancelled,
    /// Failed with an error or isolated panic.
    Failed {
        /// Non-sensitive failure summary.
        reason: String,
    },
}

/// Progress snapshot reported by a background task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskProgress {
    /// Units processed so far.
    pub processed: u64,
    /// Total expected units, if known.
    pub total: Option<u64>,
}

/// Immutable status snapshot of a scheduled task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskInfo {
    /// Unique task identifier.
    pub id: TaskId,
    /// Human-readable operational name (non-sensitive).
    pub name: String,
    /// Owning module identifier.
    pub module: ModuleId,
    /// Current lifecycle state.
    pub state: TaskState,
    /// Optional progress measurement.
    pub progress: Option<TaskProgress>,
    /// UTC creation timestamp.
    pub created_at: DateTime<Utc>,
    /// UTC timestamp of most recent state/progress update.
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug)]
struct TaskRecord {
    info: TaskInfo,
    cancel_token: CancellationToken,
}

#[derive(Debug)]
struct SchedulerInner {
    semaphore: Arc<Semaphore>,
    root_cancel: CancellationToken,
    records: RwLock<HashMap<TaskId, TaskRecord>>,
    handles: tokio::sync::Mutex<HashMap<TaskId, JoinHandle<()>>>,
    max_concurrency: usize,
}

/// Context passed into every scheduled task closure.
#[derive(Debug, Clone)]
pub struct TaskContext {
    task_id: TaskId,
    cancel_token: CancellationToken,
    inner: Arc<SchedulerInner>,
}

impl TaskContext {
    /// Returns the unique task identifier.
    #[must_use]
    pub const fn task_id(&self) -> TaskId {
        self.task_id
    }

    /// Returns a reference to the task's cooperative cancellation token.
    #[must_use]
    pub fn cancel_token(&self) -> &CancellationToken {
        &self.cancel_token
    }

    /// Returns true if cancellation was requested for this task or the entire app.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancel_token.is_cancelled()
    }

    /// Updates progress metadata for this task.
    pub fn report_progress(&self, processed: u64, total: Option<u64>) {
        if let Ok(mut guard) = self.inner.records.write() {
            if let Some(rec) = guard.get_mut(&self.task_id) {
                rec.info.progress = Some(TaskProgress { processed, total });
                rec.info.updated_at = Utc::now();
            }
        }
    }
}

/// Handle returned when a task is submitted to [`TaskScheduler`].
#[derive(Debug, Clone)]
pub struct TaskHandle {
    id: TaskId,
    cancel_token: CancellationToken,
}

impl TaskHandle {
    /// Returns the submitted task's identifier.
    #[must_use]
    pub const fn id(&self) -> TaskId {
        self.id
    }

    /// Requests cooperative cancellation of this task.
    pub fn cancel(&self) {
        self.cancel_token.cancel();
    }
}

/// Guard that aborts a spawned [`JoinHandle`] if the outer task is aborted or dropped.
struct AbortOnDrop<T>(JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Concurrency-bounded background task scheduler shared across Atlas modules.
#[derive(Debug, Clone)]
pub struct TaskScheduler {
    inner: Arc<SchedulerInner>,
}

impl TaskScheduler {
    /// Creates a new scheduler with `max_concurrency` permits (minimum 1).
    #[must_use]
    pub fn new(max_concurrency: usize, root_cancel: CancellationToken) -> Self {
        let bounded = max_concurrency.max(1);
        Self {
            inner: Arc::new(SchedulerInner {
                semaphore: Arc::new(Semaphore::new(bounded)),
                root_cancel,
                records: RwLock::new(HashMap::new()),
                handles: tokio::sync::Mutex::new(HashMap::new()),
                max_concurrency: bounded,
            }),
        }
    }

    /// Returns the configured maximum concurrency limit.
    #[must_use]
    pub fn max_concurrency(&self) -> usize {
        self.inner.max_concurrency
    }

    /// Submits an asynchronous background task to run within the concurrency limit.
    ///
    /// Rejects submission if the scheduler has already begun shutting down.
    pub async fn spawn_task<F, Fut>(
        &self,
        module: ModuleId,
        name: impl Into<String>,
        work: F,
    ) -> AtlasResult<TaskHandle>
    where
        F: FnOnce(TaskContext) -> Fut + Send + 'static,
        Fut: Future<Output = AtlasResult<()>> + Send + 'static,
    {
        if self.inner.root_cancel.is_cancelled() {
            return Err(AtlasError::Cancelled(
                "scheduler is shutting down; refusing new tasks".to_owned(),
            ));
        }

        let task_id = TaskId::new();
        let name = name.into();
        let cancel_token = self.inner.root_cancel.child_token();
        let now = Utc::now();

        {
            let mut guard = self
                .inner
                .records
                .write()
                .map_err(|_| AtlasError::Internal("task registry lock poisoned".to_owned()))?;
            guard.insert(
                task_id,
                TaskRecord {
                    info: TaskInfo {
                        id: task_id,
                        name: name.clone(),
                        module: module.clone(),
                        state: TaskState::Queued,
                        progress: None,
                        created_at: now,
                        updated_at: now,
                    },
                    cancel_token: cancel_token.clone(),
                },
            );
        }

        let inner = Arc::clone(&self.inner);
        let task_cancel = cancel_token.clone();
        let ctx = TaskContext {
            task_id,
            cancel_token: cancel_token.clone(),
            inner: Arc::clone(&self.inner),
        };

        // Hold handles lock across spawn + insert so task cleanup on completion
        // is guaranteed to observe the inserted entry without racing.
        let mut handles = self.inner.handles.lock().await;
        let join_handle = tokio::spawn(async move {
            // Acquire concurrency permit while respecting cancellation.
            let permit = tokio::select! {
                () = task_cancel.cancelled() => {
                    set_task_state(&inner, task_id, TaskState::Cancelled);
                    remove_handle(&inner, task_id).await;
                    return;
                }
                acquired = inner.semaphore.clone().acquire_owned() => {
                    match acquired {
                        Ok(p) => p,
                        Err(_) => {
                            set_task_state(&inner, task_id, TaskState::Cancelled);
                            remove_handle(&inner, task_id).await;
                            return;
                        }
                    }
                }
            };

            if task_cancel.is_cancelled() {
                drop(permit);
                set_task_state(&inner, task_id, TaskState::Cancelled);
                remove_handle(&inner, task_id).await;
                return;
            }

            set_task_state(&inner, task_id, TaskState::Running);

            // Spawn inner work wrapped in AbortOnDrop so aborting the outer task
            // immediately aborts work(ctx) rather than detaching it.
            let mut worker_guard = AbortOnDrop(tokio::spawn(async move { work(ctx).await }));
            let worker_result = (&mut worker_guard.0).await;
            drop(permit);

            match worker_result {
                Ok(Ok(())) => {
                    if task_cancel.is_cancelled() {
                        set_task_state(&inner, task_id, TaskState::Cancelled);
                    } else {
                        set_task_state(&inner, task_id, TaskState::Completed);
                    }
                }
                Ok(Err(AtlasError::Cancelled(_))) => {
                    set_task_state(&inner, task_id, TaskState::Cancelled);
                }
                Ok(Err(err)) => {
                    tracing::warn!(
                        module = %module,
                        task_id = %task_id,
                        task_name = %name,
                        "scheduled task failed"
                    );
                    set_task_state(
                        &inner,
                        task_id,
                        TaskState::Failed {
                            reason: err.to_string(),
                        },
                    );
                }
                Err(join_err) => {
                    let reason = if join_err.is_panic() {
                        panic_payload_message(join_err.into_panic().as_ref())
                    } else {
                        join_err.to_string()
                    };
                    tracing::error!(
                        module = %module,
                        task_id = %task_id,
                        task_name = %name,
                        "isolated panic in scheduled background task"
                    );
                    set_task_state(&inner, task_id, TaskState::Failed { reason });
                }
            }

            remove_handle(&inner, task_id).await;
        });

        handles.insert(task_id, join_handle);
        drop(handles);

        Ok(TaskHandle {
            id: task_id,
            cancel_token,
        })
    }

    /// Cancels a single task by ID.
    pub fn cancel_task(&self, id: TaskId) -> AtlasResult<()> {
        let guard = self
            .inner
            .records
            .read()
            .map_err(|_| AtlasError::Internal("task registry lock poisoned".to_owned()))?;
        let record = guard.get(&id).ok_or_else(|| AtlasError::NotFound {
            entity: "Task".to_owned(),
            id: id.to_string(),
        })?;
        record.cancel_token.cancel();
        Ok(())
    }

    /// Requests cancellation of all active and queued tasks.
    pub fn cancel_all(&self) {
        self.inner.root_cancel.cancel();
    }

    /// Waits for a specific task to finish (useful in tests and orchestrated pipelines).
    pub async fn wait_for(&self, id: TaskId) -> AtlasResult<Option<TaskInfo>> {
        let handle = {
            let mut handles = self.inner.handles.lock().await;
            handles.remove(&id)
        };
        if let Some(h) = handle {
            let _ = h.await;
        }
        Ok(self.task_info(id))
    }

    /// Returns a snapshot of a task's current state.
    #[must_use]
    pub fn task_info(&self, id: TaskId) -> Option<TaskInfo> {
        self.inner
            .records
            .read()
            .ok()
            .and_then(|g| g.get(&id).map(|r| r.info.clone()))
    }

    /// Returns snapshots of all tracked tasks.
    #[must_use]
    pub fn list_tasks(&self) -> Vec<TaskInfo> {
        self.inner
            .records
            .read()
            .map(|g| g.values().map(|r| r.info.clone()).collect())
            .unwrap_or_default()
    }

    /// Removes finished (`Completed`, `Cancelled`, or `Failed`) metadata records
    /// to prevent unbounded growth in long-running sessions.
    #[must_use]
    pub fn prune_finished_tasks(&self) -> usize {
        if let Ok(mut guard) = self.inner.records.write() {
            let before = guard.len();
            guard.retain(|_, rec| matches!(rec.info.state, TaskState::Queued | TaskState::Running));
            before.saturating_sub(guard.len())
        } else {
            0
        }
    }

    /// Cancels all tasks and waits up to `timeout` for them to exit cleanly.
    ///
    /// Tasks that ignore cooperative cancellation past `timeout` are forcibly aborted
    /// along with their inner worker futures.
    pub async fn shutdown(&self, timeout: Duration) {
        self.cancel_all();
        let handles: Vec<(TaskId, JoinHandle<()>)> = {
            let mut guard = self.inner.handles.lock().await;
            guard.drain().collect()
        };

        let deadline = tokio::time::Instant::now() + timeout;
        for (task_id, mut handle) in handles {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                handle.abort();
                let _ = handle.await;
                set_task_state(&self.inner, task_id, TaskState::Cancelled);
                continue;
            }
            if tokio::time::timeout(remaining, &mut handle).await.is_err() {
                tracing::warn!(
                    task_id = %task_id,
                    "timed out waiting for background task during shutdown; aborting"
                );
                handle.abort();
                let _ = handle.await;
                set_task_state(&self.inner, task_id, TaskState::Cancelled);
            }
        }
    }
}

async fn remove_handle(inner: &SchedulerInner, task_id: TaskId) {
    let mut guard = inner.handles.lock().await;
    guard.remove(&task_id);
}

fn set_task_state(inner: &SchedulerInner, task_id: TaskId, state: TaskState) {
    if let Ok(mut guard) = inner.records.write() {
        if let Some(rec) = guard.get_mut(&task_id) {
            rec.info.state = state;
            rec.info.updated_at = Utc::now();
        }
    }
}
