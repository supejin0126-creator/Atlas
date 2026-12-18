//! Atlas Core — foundational runtime, error boundaries, configuration, event bus,
//! module registry, task scheduler, logging, and security primitives.

pub mod config;
pub mod error;
pub mod events;
pub mod id;
pub mod logging;
pub mod module;
pub mod scheduler;
pub mod security;
pub mod state;

pub use config::{AppConfig, LogConfig, PlatformKind, ResourceLimits, UiLayoutMode};
pub use error::{isolate_async, isolate_sync, AtlasError, AtlasResult, ModuleHealth};
pub use events::{
    AtlasEvent, EventBus, EventEnvelope, EventSubscriber, FileChangeKind, PlaybackEventState,
};
pub use id::{
    CollectionId, EdgeId, ExtensionId, FileId, IndexJobId, LearningRecordId, ModuleId, NodeId,
    SoundId, TagId, TaskId, VocabularyDeckId, VocabularyId,
};
pub use logging::init_logging;
pub use module::{Module, ModuleContext, ModuleDescriptor, ModuleRegistry};
pub use scheduler::{TaskContext, TaskHandle, TaskInfo, TaskProgress, TaskScheduler, TaskState};
pub use security::{
    normalize_lexical, sanitize_relative_path, validate_within_root, ConsentToken, Redacted,
};
pub use state::{AppLifecycleState, AppState};

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use async_trait::async_trait;

    use super::*;

    struct HealthyModule {
        id: ModuleId,
        init_count: Arc<AtomicUsize>,
        shutdown_count: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Module for HealthyModule {
        fn descriptor(&self) -> ModuleDescriptor {
            ModuleDescriptor {
                id: self.id.clone(),
                name: "Healthy",
                version: "0.1.0",
                description: "Healthy test module",
            }
        }

        async fn init(&mut self, _ctx: ModuleContext) -> AtlasResult<()> {
            self.init_count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        async fn shutdown(&mut self) -> AtlasResult<()> {
            self.shutdown_count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct FailingInitModule;

    #[async_trait]
    impl Module for FailingInitModule {
        fn descriptor(&self) -> ModuleDescriptor {
            ModuleDescriptor {
                id: ModuleId::Custom("failing-init".to_owned()),
                name: "FailingInit",
                version: "0.1.0",
                description: "Always fails init",
            }
        }

        async fn init(&mut self, _ctx: ModuleContext) -> AtlasResult<()> {
            Err(AtlasError::Internal("simulated init failure".to_owned()))
        }

        async fn shutdown(&mut self) -> AtlasResult<()> {
            Ok(())
        }
    }

    struct PanickingModule;

    #[async_trait]
    impl Module for PanickingModule {
        fn descriptor(&self) -> ModuleDescriptor {
            ModuleDescriptor {
                id: ModuleId::Custom("panicking-mod".to_owned()),
                name: "Panicking",
                version: "0.1.0",
                description: "Panics during init",
            }
        }

        async fn init(&mut self, _ctx: ModuleContext) -> AtlasResult<()> {
            panic!("simulated module panic");
        }

        async fn shutdown(&mut self) -> AtlasResult<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn module_failure_and_panic_are_isolated_from_healthy_modules() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(AppConfig::for_data_dir(dir.path())).expect("app state");

        let init_count = Arc::new(AtomicUsize::new(0));
        let shutdown_count = Arc::new(AtomicUsize::new(0));

        state
            .register_module(Box::new(FailingInitModule))
            .await
            .expect("register failing");
        state
            .register_module(Box::new(PanickingModule))
            .await
            .expect("register panicking");
        state
            .register_module(Box::new(HealthyModule {
                id: ModuleId::Files,
                init_count: Arc::clone(&init_count),
                shutdown_count: Arc::clone(&shutdown_count),
            }))
            .await
            .expect("register healthy");

        let results = state.start().await.expect("start app");
        assert_eq!(results.len(), 3);
        assert!(results[0].1.is_err());
        assert!(matches!(results[1].1, Err(AtlasError::ModulePanic { .. })));
        assert!(results[2].1.is_ok());

        assert_eq!(init_count.load(Ordering::SeqCst), 1);
        assert_eq!(
            state.module_status(&ModuleId::Files).await,
            Some(ModuleHealth::Running)
        );
        assert!(matches!(
            state
                .module_status(&ModuleId::Custom("panicking-mod".to_owned()))
                .await,
            Some(ModuleHealth::Faulted { .. })
        ));

        // Enable / disable lifecycle on healthy module
        state
            .disable_module(&ModuleId::Files)
            .await
            .expect("disable files");
        assert_eq!(shutdown_count.load(Ordering::SeqCst), 1);
        assert_eq!(
            state.module_status(&ModuleId::Files).await,
            Some(ModuleHealth::Disabled)
        );

        state
            .enable_module(&ModuleId::Files)
            .await
            .expect("re-enable files");
        assert_eq!(init_count.load(Ordering::SeqCst), 2);
        assert_eq!(
            state.module_status(&ModuleId::Files).await,
            Some(ModuleHealth::Running)
        );

        state
            .shutdown(Duration::from_secs(2))
            .await
            .expect("shutdown");
        assert_eq!(shutdown_count.load(Ordering::SeqCst), 2);
        assert_eq!(state.lifecycle_state(), AppLifecycleState::Stopped);
    }

    #[tokio::test]
    async fn duplicate_module_registration_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(AppConfig::for_data_dir(dir.path())).expect("app state");

        let make = || {
            Box::new(HealthyModule {
                id: ModuleId::Graph,
                init_count: Arc::new(AtomicUsize::new(0)),
                shutdown_count: Arc::new(AtomicUsize::new(0)),
            })
        };

        state.register_module(make()).await.expect("first register");
        let err = state
            .register_module(make())
            .await
            .expect_err("duplicate must fail");
        assert!(matches!(err, AtlasError::ModuleAlreadyRegistered(_)));
    }

    #[tokio::test]
    async fn event_bus_delivers_events_and_handles_lag_gracefully() {
        let bus = EventBus::new(16);
        let mut sub = bus.subscribe();

        let file_id = FileId::new();
        let delivered = bus.publish(
            ModuleId::Files,
            AtlasEvent::FileChanged {
                file_id,
                change: FileChangeKind::Created,
            },
        );
        assert_eq!(delivered, 1);

        let envelope = sub.recv().await.expect("receive event");
        assert_eq!(envelope.source, ModuleId::Files);
        assert_eq!(
            envelope.event,
            AtlasEvent::FileChanged {
                file_id,
                change: FileChangeKind::Created,
            }
        );

        // Overflow channel capacity to verify Lagged recovery
        for i in 0..40_u64 {
            bus.publish(
                ModuleId::Indexer,
                AtlasEvent::IndexProgress {
                    job_id: IndexJobId::new(),
                    processed: i,
                    total: Some(40),
                },
            );
        }
        let recovered = sub.recv().await.expect("must recover after lag");
        assert_eq!(recovered.source, ModuleId::Indexer);
    }

    #[tokio::test]
    async fn scheduler_enforces_concurrency_cancellation_and_panic_isolation() {
        let root = tokio_util::sync::CancellationToken::new();
        let scheduler = TaskScheduler::new(2, root);

        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::new();
        for i in 0..6 {
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            let h = scheduler
                .spawn_task(
                    ModuleId::Indexer,
                    format!("job-{i}"),
                    move |ctx| async move {
                        let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(current, Ordering::SeqCst);
                        ctx.report_progress(1, Some(2));
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        ctx.report_progress(2, Some(2));
                        active.fetch_sub(1, Ordering::SeqCst);
                        Ok(())
                    },
                )
                .await
                .expect("spawn job");
            handles.push(h);
        }

        for h in handles {
            let info = scheduler
                .wait_for(h.id())
                .await
                .expect("wait")
                .expect("info");
            assert_eq!(info.state, TaskState::Completed);
            assert_eq!(
                info.progress,
                Some(TaskProgress {
                    processed: 2,
                    total: Some(2),
                })
            );
        }
        assert!(peak.load(Ordering::SeqCst) <= 2);

        // Panicking background task is isolated
        let panic_handle = scheduler
            .spawn_task(ModuleId::Indexer, "panic-job", |_ctx| async move {
                panic!("boom");
            })
            .await
            .expect("spawn panic job");
        let panic_info = scheduler
            .wait_for(panic_handle.id())
            .await
            .expect("wait")
            .expect("info");
        assert!(matches!(panic_info.state, TaskState::Failed { .. }));

        // Cooperative cancellation works
        let cancel_handle = scheduler
            .spawn_task(ModuleId::Indexer, "cancel-job", |ctx| async move {
                ctx.cancel_token().cancelled().await;
                Err(AtlasError::Cancelled("cancelled by user".to_owned()))
            })
            .await
            .expect("spawn cancel job");
        scheduler
            .cancel_task(cancel_handle.id())
            .expect("cancel task");
        let cancel_info = scheduler
            .wait_for(cancel_handle.id())
            .await
            .expect("wait")
            .expect("info");
        assert_eq!(cancel_info.state, TaskState::Cancelled);

        assert!(scheduler.prune_finished_tasks() > 0);

        // Non-cooperative task that ignores cancellation must be forcibly aborted on shutdown,
        // including its inner work future (verified via Drop guard).
        let started_notify = Arc::new(tokio::sync::Notify::new());
        let dropped_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let started_clone = Arc::clone(&started_notify);
        let dropped_clone = Arc::clone(&dropped_flag);

        struct DropFlag(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let stuck_handle = scheduler
            .spawn_task(ModuleId::Indexer, "stuck-job", move |_ctx| async move {
                let _guard = DropFlag(dropped_clone);
                started_clone.notify_one();
                std::future::pending::<()>().await;
                Ok(())
            })
            .await
            .expect("spawn stuck job");

        started_notify.notified().await;
        scheduler.shutdown(Duration::from_millis(50)).await;
        // Yield briefly so Tokio finishes dropping the aborted inner task.
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(20)).await;

        assert!(
            dropped_flag.load(Ordering::SeqCst),
            "non-cooperative inner task must be aborted and dropped on shutdown"
        );
        assert_eq!(
            scheduler.task_info(stuck_handle.id()).map(|i| i.state),
            Some(TaskState::Cancelled)
        );
    }

    #[tokio::test]
    async fn config_validation_and_persistence_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("atlas.config.json");
        let cfg = AppConfig::for_data_dir(dir.path());
        cfg.save_to_file(&cfg_path).await.expect("save config");

        let loaded = AppConfig::load_from_file(&cfg_path)
            .await
            .expect("load config");
        assert_eq!(loaded, cfg);

        // Saving over an existing config file succeeds cleanly via backup swap
        let mut updated = cfg.clone();
        updated.resource_limits.max_concurrent_tasks = 8;
        updated
            .save_to_file(&cfg_path)
            .await
            .expect("overwrite config");
        let reloaded = AppConfig::load_from_file(&cfg_path)
            .await
            .expect("reload config");
        assert_eq!(reloaded.resource_limits.max_concurrent_tasks, 8);

        // Mobile must reject DesktopDualPanel (spec 13.4)
        let mut mobile_cfg = cfg.clone();
        mobile_cfg.platform = PlatformKind::Android;
        mobile_cfg.ui_mode = UiLayoutMode::DesktopDualPanel;
        assert!(mobile_cfg.validate().is_err());

        // Redaction guard cannot be disabled (spec 17.4)
        let mut unsafe_log_cfg = cfg;
        unsafe_log_cfg.logging.redact_user_content = false;
        assert!(unsafe_log_cfg.validate().is_err());
    }

    #[test]
    fn security_primitives_block_traversal_and_redact_sensitive_content() {
        let secret = Redacted::new("private user diary content".to_owned());
        assert_eq!(format!("{secret}"), "[REDACTED]");
        assert_eq!(format!("{secret:?}"), "[REDACTED]");
        assert_eq!(secret.expose(), "private user diary content");

        let base = Path::new("atlas_root");
        assert!(sanitize_relative_path(base, Path::new("../escape.txt")).is_err());
        assert!(sanitize_relative_path(base, Path::new("a/../../escape.txt")).is_err());
        assert!(sanitize_relative_path(base, Path::new("/etc/passwd")).is_err());
        let ok = sanitize_relative_path(base, Path::new("notes/sub/../today.md"))
            .expect("safe nested relative path");
        assert_eq!(
            ok,
            PathBuf::from("atlas_root").join("notes").join("today.md")
        );

        // Consent validation: matching action required, mismatches and forged tokens rejected
        assert!(ConsentToken::confirm("   ").is_err());
        let token = ConsentToken::confirm("delete file").expect("consent");
        assert!(token.require_confirmed("delete file").is_ok());
        assert!(matches!(
            token.require_confirmed("delete vocabulary deck"),
            Err(AtlasError::ConsentRequired { .. })
        ));
        assert!(matches!(
            token.require_confirmed("   "),
            Err(AtlasError::ConsentRequired { .. })
        ));
        let forged: ConsentToken = serde_json::from_str(
            r#"{"action":"","confirmed_at":"2026-01-01T00:00:00Z","confirmed_by_user":true}"#,
        )
        .expect("deserialize forged token");
        assert!(matches!(
            forged.require_confirmed(""),
            Err(AtlasError::ConsentRequired { .. })
        ));

        // Sync panic isolation
        let isolated: AtlasResult<()> = isolate_sync(&ModuleId::Files, || {
            panic!("sync boom");
        });
        assert!(matches!(isolated, Err(AtlasError::ModulePanic { .. })));

        // Logging init is idempotent and enforces redaction
        assert!(init_logging(&LogConfig::default()).is_ok());
        assert!(init_logging(&LogConfig::default()).is_ok());

        // Real filesystem root boundary verification (including empty/`.` root & symlink escape)
        assert_eq!(
            normalize_lexical(Path::new(".")).expect("normalize dot"),
            PathBuf::from(".")
        );
        assert_eq!(
            normalize_lexical(Path::new("./a/..")).expect("normalize dot collapse"),
            PathBuf::from(".")
        );

        let root_dir = tempfile::tempdir().expect("root tempdir");
        let outside_dir = tempfile::tempdir().expect("outside tempdir");
        assert!(matches!(
            validate_within_root(Path::new(""), outside_dir.path()),
            Err(AtlasError::PathViolation(_))
        ));
        assert!(matches!(
            validate_within_root(Path::new("."), outside_dir.path()),
            Err(AtlasError::PathViolation(_))
        ));
        assert!(matches!(
            validate_within_root(Path::new("."), Path::new("/etc/passwd")),
            Err(AtlasError::PathViolation(_))
        ));

        let nested_file = root_dir.path().join("docs").join("note.md");
        assert!(validate_within_root(root_dir.path(), &nested_file).is_ok());
        assert!(validate_within_root(root_dir.path(), Path::new("docs/note.md")).is_ok());
        assert!(validate_within_root(root_dir.path(), Path::new("../escape.md")).is_err());
        assert!(validate_within_root(root_dir.path(), outside_dir.path()).is_err());

        // Test symlink escape and dangling symlink rejection when OS allows creating symlinks
        let dangling_link = root_dir.path().join("dangling_escape");
        let outside_missing = outside_dir.path().join("does_not_exist.txt");
        let outside_existing = outside_dir.path().join("secret.txt");
        std::fs::write(&outside_existing, b"secret").expect("write outside file");
        let escape_link = root_dir.path().join("live_escape");

        #[cfg(unix)]
        let symlink_attempt = (
            std::os::unix::fs::symlink(&outside_missing, &dangling_link),
            std::os::unix::fs::symlink(&outside_existing, &escape_link),
        );
        #[cfg(windows)]
        let symlink_attempt = (
            std::os::windows::fs::symlink_file(&outside_missing, &dangling_link),
            std::os::windows::fs::symlink_file(&outside_existing, &escape_link),
        );

        if symlink_attempt.0.is_ok() {
            assert!(matches!(
                validate_within_root(root_dir.path(), &dangling_link),
                Err(AtlasError::PathViolation(_))
            ));
            assert!(matches!(
                validate_within_root(root_dir.path(), &dangling_link.join("child")),
                Err(AtlasError::PathViolation(_))
            ));
        }
        if symlink_attempt.1.is_ok() {
            assert!(matches!(
                validate_within_root(root_dir.path(), &escape_link),
                Err(AtlasError::PathViolation(_))
            ));
        }
    }

    #[tokio::test]
    async fn isolate_async_catches_panics() {
        let res: AtlasResult<()> = isolate_async(&ModuleId::Search, async {
            panic!("async boom");
        })
        .await;
        assert!(matches!(res, Err(AtlasError::ModulePanic { .. })));
    }
}
