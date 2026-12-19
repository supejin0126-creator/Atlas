//! Atlas Tauri v2 desktop (Windows/Linux) and mobile (Android) application entry point.

use std::path::PathBuf;

use tauri::Manager;

use atlas_bridge::AtlasRuntime;
use atlas_core::{init_logging, AppConfig};

pub mod commands;

/// Resolves default local data and workspace directories for the running platform.
///
/// Fails explicitly if the platform data directory cannot be resolved so user databases
/// and files are never silently placed into volatile OS temp directories.
fn resolve_default_paths(
    app: &tauri::App,
) -> Result<(PathBuf, PathBuf), Box<dyn std::error::Error>> {
    let data_dir = app.path().app_data_dir()?;
    let workspace_dir = data_dir.join("workspace");
    Ok((data_dir, workspace_dir))
}

/// Starts the Tauri v2 application shell for desktop (Windows/Linux) and Android mobile.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let (data_dir, workspace_dir) = resolve_default_paths(app)?;
            let config = AppConfig::for_data_dir(data_dir);
            let _ = init_logging(&config.logging);

            let runtime =
                tauri::async_runtime::block_on(AtlasRuntime::bootstrap(config, workspace_dir))
                    .map_err(|err| Box::new(err) as Box<dyn std::error::Error>)?;

            tracing::info!("Atlas Tauri v2 shell initialized");
            app.manage(runtime);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // 1. Home / System
            commands::get_app_info,
            commands::get_home_summary,
            // 2. Files
            commands::files_list_dir,
            commands::files_preview,
            commands::files_properties,
            commands::files_create_dir,
            commands::files_create_file,
            commands::files_rename,
            commands::files_copy,
            commands::files_move,
            commands::files_delete,
            commands::files_list_favorites,
            commands::files_toggle_favorite,
            commands::files_find_duplicates,
            // 3. Dual Panel (Desktop only)
            commands::dual_panel_get_state,
            commands::dual_panel_open_tab,
            commands::dual_panel_close_tab,
            commands::dual_panel_navigate,
            commands::dual_panel_set_active,
            commands::dual_panel_transfer,
            // 4. Knowledge Graph
            commands::graph_get_snapshot,
            commands::graph_create_node,
            commands::graph_delete_node,
            commands::graph_add_manual_edge,
            commands::graph_delete_edge,
            commands::graph_recompute_auto_links,
            commands::graph_save_layout,
            commands::graph_compute_layout,
            // 5. Search
            commands::search_query,
            commands::search_rebuild_index,
            // 6. Collections & Tags
            commands::collections_list,
            commands::collections_create,
            commands::collections_delete,
            commands::collections_list_items,
            commands::collections_add_item,
            commands::collections_remove_item,
            commands::tags_create,
            commands::tags_delete,
            // 7. Soundboard
            commands::soundboard_list,
            commands::soundboard_import_mp3,
            commands::soundboard_update,
            commands::soundboard_delete,
            commands::soundboard_play,
            commands::soundboard_pause,
            commands::soundboard_stop,
            commands::soundboard_stop_all,
            commands::soundboard_seek,
            commands::soundboard_set_volume,
            commands::soundboard_set_mode,
            commands::soundboard_trigger_shortcut,
            commands::soundboard_backup,
            commands::soundboard_restore,
            // 8. Vocabulary
            commands::vocab_list_decks,
            commands::vocab_create_deck,
            commands::vocab_rename_deck,
            commands::vocab_delete_deck,
            commands::vocab_list_words,
            commands::vocab_add_word,
            commands::vocab_update_word,
            commands::vocab_delete_word,
            commands::vocab_import_bulk,
            commands::vocab_import_csv,
            commands::vocab_export_csv,
            commands::vocab_import_from_deck,
            commands::vocab_build_quiz,
            commands::vocab_submit_answer,
            commands::vocab_daily_stats,
            commands::vocab_pronounce_offline,
            commands::vocab_backup,
            commands::vocab_restore,
            // 9. Settings
            commands::settings_get,
            commands::settings_update,
            commands::settings_db_integrity,
            commands::settings_db_backup,
            commands::settings_db_restore,
            // 10. Indexing Monitor
            commands::indexing_get_status,
            commands::indexing_start,
            commands::indexing_pause,
            commands::indexing_resume,
            commands::indexing_cancel,
            commands::indexing_verify,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Atlas Tauri application")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(runtime) = app_handle.try_state::<AtlasRuntime>() {
                    let _ = tauri::async_runtime::block_on(runtime.shutdown());
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use atlas_bridge::AtlasRuntime;
    use atlas_core::AppConfig;

    #[tokio::test]
    async fn tauri_shell_bootstraps_atlas_runtime_headlessly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = AppConfig::for_data_dir(dir.path().join("data"));
        let rt = AtlasRuntime::bootstrap(cfg, dir.path().join("workspace"))
            .await
            .expect("bootstrap");
        let info = rt.get_app_info().await.expect("info");
        assert_eq!(info.version, "0.1.0");
        assert!(!info.ai_enabled);
        rt.shutdown().await.expect("shutdown");
    }
}
