//! Phase 2 integration tests for `atlas-files` (spec.md Sections 7, 17.1, 19.2).
//!
//! Covers:
//! - Create, copy (file & recursive dir), move, rename, and all 4 `ConflictPolicy` variants
//! - Copy/move directory into itself or descendant rejection
//! - `ConsentToken` enforcement (mismatched / forged / valid), managed trash, restore, empty_trash
//! - Path traversal, outside-root, and symlink escape rejection
//! - `LocalFileExplorer` sorting, filtering, breadcrumbs, folder tree, and SHA-256 properties
//! - Streaming SHA-256 hashing and size-bucketed `find_duplicates`
//! - Cancellable batch operations with progress callbacks
//! - `DualPanelState` multi-tab navigation, cross-panel copy/move, and Android mobile guard
//! - `SafeFilePreviewer` and `FavoritesStore` (`InMemory` + `JsonFile`)

use std::sync::{Arc, Mutex};

use tokio_util::sync::CancellationToken;

use atlas_core::{AtlasError, ConsentToken, PlatformKind};
use atlas_files::{
    ConflictPolicy, DirectoryExplorer, DualPanelController, DualPanelState, FavoritesStore,
    FileFilter, FileOperations, FilePreviewer, InMemoryFavoritesStore, JsonFileFavoritesStore,
    LocalFileExplorer, LocalFileService, PanelId, PreviewKind, SafeFilePreviewer, SortField,
    SortOrder, DELETE_CONSENT_ACTION, EMPTY_TRASH_CONSENT_ACTION,
};

#[tokio::test]
async fn create_copy_move_rename_all_conflict_policies_and_self_descendant_guard() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("workspace");
    let trash = dir.path().join("trash");
    tokio::fs::create_dir_all(&root).await.expect("mkdir root");

    let svc = LocalFileService::scoped(&root, &trash).expect("scoped service");

    // 1. Create directory & seed files
    let src_dir = root.join("src_dir");
    let nested_dir = src_dir.join("nested");
    svc.create_directory(&nested_dir)
        .await
        .expect("create nested dir");

    let src_file = src_dir.join("hello.txt");
    tokio::fs::write(&src_file, b"original-content")
        .await
        .expect("write src_file");
    tokio::fs::write(nested_dir.join("child.txt"), b"child-data")
        .await
        .expect("write child");

    // 2. Copy file & test all 4 ConflictPolicy variants
    let dest_file = root.join("dest.txt");
    let copied = svc
        .copy_entry(&src_file, &dest_file, ConflictPolicy::Fail)
        .await
        .expect("initial copy");
    assert_eq!(
        tokio::fs::read(&copied).await.expect("read copied"),
        b"original-content"
    );

    // Prepare updated source to distinguish Overwrite vs Skip vs Rename
    tokio::fs::write(&src_file, b"updated-content")
        .await
        .expect("update src_file");

    // Fail policy
    assert!(matches!(
        svc.copy_entry(&src_file, &dest_file, ConflictPolicy::Fail)
            .await,
        Err(AtlasError::AlreadyExists { .. })
    ));

    // Skip policy preserves existing destination
    let skipped = svc
        .copy_entry(&src_file, &dest_file, ConflictPolicy::Skip)
        .await
        .expect("skip copy");
    assert_eq!(
        tokio::fs::read(&skipped).await.expect("read skipped"),
        b"original-content"
    );

    // Rename policy creates a new non-conflicting file alongside existing one
    let renamed_copy = svc
        .copy_entry(&src_file, &dest_file, ConflictPolicy::Rename)
        .await
        .expect("rename copy");
    assert_ne!(renamed_copy, dest_file);
    assert_eq!(
        tokio::fs::read(&renamed_copy)
            .await
            .expect("read renamed copy"),
        b"updated-content"
    );
    assert_eq!(
        tokio::fs::read(&dest_file)
            .await
            .expect("existing preserved"),
        b"original-content"
    );

    // Overwrite policy replaces destination content
    let overwritten = svc
        .copy_entry(&src_file, &dest_file, ConflictPolicy::Overwrite)
        .await
        .expect("overwrite copy");
    assert_eq!(
        tokio::fs::read(&overwritten)
            .await
            .expect("read overwritten"),
        b"updated-content"
    );

    // 3. Recursive directory copy & guard against copy/move into self or descendant
    let copied_dir = svc
        .copy_entry(&src_dir, &root.join("src_dir_copy"), ConflictPolicy::Fail)
        .await
        .expect("recursive dir copy");
    assert_eq!(
        tokio::fs::read(copied_dir.join("nested").join("child.txt"))
            .await
            .expect("read copied child"),
        b"child-data"
    );

    assert!(svc
        .copy_entry(&src_dir, &src_dir.join("sub_inside"), ConflictPolicy::Fail)
        .await
        .is_err());
    assert!(svc
        .move_entry(
            &src_dir,
            &nested_dir.join("moved_here"),
            ConflictPolicy::Fail
        )
        .await
        .is_err());

    // 4. Rename & move
    let renamed = svc
        .rename_entry(&dest_file, "renamed.txt")
        .await
        .expect("rename file");
    assert_eq!(
        renamed.file_name().and_then(|n| n.to_str()),
        Some("renamed.txt")
    );
    assert!(!dest_file.exists());

    // Invalid filenames rejected
    assert!(svc.rename_entry(&renamed, "../escape.txt").await.is_err());
    assert!(svc.rename_entry(&renamed, "C:evil.txt").await.is_err());

    let moved_dest = root.join("moved_dir").join("final.txt");
    svc.create_directory(&root.join("moved_dir"))
        .await
        .expect("create moved_dir");
    let moved = svc
        .move_entry(&renamed, &moved_dest, ConflictPolicy::Fail)
        .await
        .expect("move file");
    assert!(!renamed.exists());
    assert_eq!(
        tokio::fs::read(&moved).await.expect("read moved"),
        b"updated-content"
    );
}

#[tokio::test]
async fn delete_enforces_consent_supports_trash_restore_and_handles_missing_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("workspace");
    let trash = dir.path().join("trash");
    tokio::fs::create_dir_all(&root).await.expect("mkdir root");

    let svc = LocalFileService::scoped(&root, &trash).expect("scoped service");
    let target = root.join("important.md");
    tokio::fs::write(&target, b"do not lose this")
        .await
        .expect("write target");

    // Wrong consent action rejected
    let wrong_consent = ConsentToken::confirm("rename_file").expect("wrong consent");
    assert!(matches!(
        svc.delete_entry(&target, true, &wrong_consent).await,
        Err(AtlasError::ConsentRequired { .. })
    ));

    // Forged unconfirmed consent token rejected
    let forged_json = r#"{"action":"delete_file","confirmed_at":"2026-12-18T00:00:00Z","confirmed_by_user":false}"#;
    let forged: ConsentToken = serde_json::from_str(forged_json).expect("deserialize forged");
    assert!(matches!(
        svc.delete_entry(&target, true, &forged).await,
        Err(AtlasError::ConsentRequired { .. })
    ));
    assert!(
        target.exists(),
        "file must remain untouched after rejected delete"
    );

    // Valid consent -> move to managed trash -> restore
    let delete_consent = ConsentToken::confirm(DELETE_CONSENT_ACTION).expect("delete consent");
    svc.delete_entry(&target, true, &delete_consent)
        .await
        .expect("trash file");
    assert!(!target.exists());

    let trashed = svc.list_trash().await.expect("list trash");
    assert_eq!(trashed.len(), 1);
    assert_eq!(trashed[0].file_name, "important.md");

    let restored = svc
        .restore_from_trash(trashed[0].id, ConflictPolicy::Fail)
        .await
        .expect("restore from trash");
    assert_eq!(
        tokio::fs::read(&restored).await.expect("read restored"),
        b"do not lose this"
    );
    assert!(svc.list_trash().await.expect("trash empty").is_empty());

    // Trash again and empty trash with explicit consent
    svc.delete_entry(&restored, true, &delete_consent)
        .await
        .expect("trash again");
    assert!(matches!(
        svc.empty_trash(&delete_consent).await,
        Err(AtlasError::ConsentRequired { .. })
    ));
    let empty_consent = ConsentToken::confirm(EMPTY_TRASH_CONSENT_ACTION).expect("empty consent");
    let purged = svc.empty_trash(&empty_consent).await.expect("empty trash");
    assert_eq!(purged, 1);
    assert!(svc.list_trash().await.expect("trash cleared").is_empty());

    // Deleting a non-existent file returns NotFound
    assert!(matches!(
        svc.delete_entry(&root.join("missing.txt"), false, &delete_consent)
            .await,
        Err(AtlasError::NotFound { .. })
    ));
}

#[tokio::test]
async fn path_traversal_outside_root_and_symlink_escape_are_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("sandbox");
    let outside = dir.path().join("outside");
    let trash = dir.path().join("trash");
    tokio::fs::create_dir_all(&root).await.expect("mkdir root");
    tokio::fs::create_dir_all(&outside)
        .await
        .expect("mkdir outside");

    let secret = outside.join("secret.txt");
    tokio::fs::write(&secret, b"top secret")
        .await
        .expect("write secret");

    let svc = LocalFileService::scoped(&root, &trash).expect("scoped svc");
    let explorer = LocalFileExplorer::scoped(&root).expect("scoped explorer");
    let previewer = SafeFilePreviewer::new().with_allowed_root(&root);

    // Direct outside path & relative traversal rejected everywhere
    let traversal = root.join("..").join("outside").join("secret.txt");
    assert!(matches!(
        svc.compute_hash(&secret).await,
        Err(AtlasError::PathViolation(_))
    ));
    assert!(matches!(
        svc.compute_hash(&traversal).await,
        Err(AtlasError::PathViolation(_))
    ));
    assert!(matches!(
        explorer.inspect_properties(&secret).await,
        Err(AtlasError::PathViolation(_))
    ));
    assert!(matches!(
        previewer.preview(&secret).await,
        Err(AtlasError::PathViolation(_))
    ));

    // Symlink escape test (best-effort on Windows if developer mode / symlink privilege is unavailable)
    let link_path = root.join("escape_link.txt");
    #[cfg(unix)]
    let symlink_res = std::os::unix::fs::symlink(&secret, &link_path);
    #[cfg(windows)]
    let symlink_res = std::os::windows::fs::symlink_file(&secret, &link_path);

    if symlink_res.is_ok() {
        assert!(matches!(
            svc.compute_hash(&link_path).await,
            Err(AtlasError::PathViolation(_))
        ));
        assert!(matches!(
            previewer.preview(&link_path).await,
            Err(AtlasError::PathViolation(_))
        ));
    }
}

#[tokio::test]
async fn explorer_sort_filter_breadcrumbs_tree_and_hash_properties() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("root");
    let sub = root.join("alpha");
    tokio::fs::create_dir_all(&sub).await.expect("mkdir sub");

    let f_small = root.join("b_notes.md");
    let f_large = root.join("a_data.json");
    let f_hidden = root.join(".hidden.txt");
    tokio::fs::write(&f_small, b"tiny")
        .await
        .expect("write small");
    tokio::fs::write(&f_large, b"{\"payload\":\"much larger json body\"}")
        .await
        .expect("write large");
    tokio::fs::write(&f_hidden, b"hidden")
        .await
        .expect("write hidden");

    let explorer = LocalFileExplorer::scoped(&root).expect("explorer");
    let svc = LocalFileService::scoped(&root, dir.path().join("trash")).expect("svc");

    // Default filter excludes hidden files
    let by_size_desc = explorer
        .list_directory(
            &root,
            SortField::Size,
            SortOrder::Descending,
            &FileFilter::default(),
        )
        .await
        .expect("list by size");
    assert!(!by_size_desc.iter().any(|e| e.name == ".hidden.txt"));

    // Filter by extension
    let md_only = explorer
        .list_directory(
            &root,
            SortField::Name,
            SortOrder::Ascending,
            &FileFilter {
                name_contains: Some("notes".to_owned()),
                extensions: vec!["md".to_owned()],
                include_hidden: false,
            },
        )
        .await
        .expect("list md only");
    assert_eq!(md_only.len(), 1);
    assert_eq!(md_only[0].name, "b_notes.md");

    // Breadcrumbs & folder tree
    let crumbs = explorer.breadcrumbs(&sub).expect("breadcrumbs");
    assert!(!crumbs.is_empty());
    assert_eq!(crumbs.last().expect("last crumb").label, "alpha");

    let tree = explorer.folder_tree(&root, 2).await.expect("folder tree");
    assert!(tree.children.iter().any(|c| c.name == "alpha"));

    // Properties with SHA-256 matches LocalFileService::compute_hash
    let props = explorer
        .inspect_properties_with_hash(&f_small, true)
        .await
        .expect("inspect with hash");
    let expected_hash = svc.compute_hash(&f_small).await.expect("compute hash");
    assert_eq!(expected_hash.len(), 64);
    assert_eq!(props.content_hash.as_deref(), Some(expected_hash.as_str()));
}

#[tokio::test]
async fn find_duplicates_and_cancellable_batch_copy_progress() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("workspace");
    let trash = dir.path().join("trash");
    let sub = root.join("sub");
    let batch_dest = root.join("batch_dest");
    tokio::fs::create_dir_all(&sub).await.expect("mkdir sub");
    tokio::fs::create_dir_all(&batch_dest)
        .await
        .expect("mkdir batch_dest");

    let dup1 = root.join("dup1.bin");
    let dup2 = sub.join("dup2.bin");
    let same_size_diff = root.join("diff.bin");
    let unique = root.join("unique.bin");

    tokio::fs::write(&dup1, b"IDENTICAL-DATA-12345")
        .await
        .expect("write dup1");
    tokio::fs::write(&dup2, b"IDENTICAL-DATA-12345")
        .await
        .expect("write dup2");
    tokio::fs::write(&same_size_diff, b"DIFFERENT-DATA-99999")
        .await
        .expect("write diff");
    tokio::fs::write(&unique, b"short")
        .await
        .expect("write unique");

    let svc = LocalFileService::scoped(&root, &trash).expect("svc");

    let groups = svc
        .find_duplicates(&root, CancellationToken::new())
        .await
        .expect("find duplicates");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].size_bytes, 20);
    assert_eq!(groups[0].paths.len(), 2);

    // Batch copy with progress callback
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let snapshots_cb = Arc::clone(&snapshots);
    let progress = svc
        .batch_copy(
            &[dup1.clone(), unique.clone()],
            &batch_dest,
            ConflictPolicy::Fail,
            CancellationToken::new(),
            Some(Arc::new(move |p| {
                snapshots_cb.lock().expect("lock snapshots").push(p);
            })),
        )
        .await
        .expect("batch copy");
    assert_eq!(progress.total_items, 2);
    assert_eq!(progress.completed_items, 2);
    assert_eq!(progress.bytes_processed, 25);
    assert!(!snapshots.lock().expect("lock").is_empty());

    // Pre-cancelled token cancels cleanly
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        svc.batch_copy(
            &[dup1],
            &batch_dest,
            ConflictPolicy::Rename,
            cancelled,
            None,
        )
        .await,
        Err(AtlasError::Cancelled(_))
    ));
}

#[tokio::test]
async fn dual_panel_rejects_android_and_supports_tabs_and_cross_panel_ops() {
    let dir = tempfile::tempdir().expect("tempdir");
    let left = dir.path().join("left");
    let left_alt = dir.path().join("left_alt");
    let right = dir.path().join("right");
    let trash = dir.path().join("trash");
    tokio::fs::create_dir_all(&left).await.expect("left");
    tokio::fs::create_dir_all(&left_alt)
        .await
        .expect("left_alt");
    tokio::fs::create_dir_all(&right).await.expect("right");

    let svc = LocalFileService::scoped(dir.path(), &trash).expect("svc");

    // Android mobile guard must reject Dual Panel mode
    assert!(matches!(
        DualPanelState::new(
            PlatformKind::Android,
            svc.clone(),
            left.clone(),
            right.clone()
        ),
        Err(AtlasError::Config(_))
    ));

    // Desktop Dual Panel
    let dual = DualPanelState::new(PlatformKind::Windows, svc, left.clone(), right.clone())
        .expect("desktop dual panel");

    let tab2 = dual
        .open_tab(PanelId::Left, left_alt.clone())
        .expect("open second tab");
    assert_eq!(dual.snapshot(PanelId::Left).expect("snap").tabs.len(), 2);

    dual.select_tab(PanelId::Left, 0).expect("select tab 0");
    assert_eq!(dual.active_path(PanelId::Left).expect("left path"), left);

    let file_a = left.join("report.txt");
    tokio::fs::write(&file_a, b"dual-panel-transfer")
        .await
        .expect("write file_a");

    let copy_prog = dual
        .copy_between_panels(
            PanelId::Left,
            std::slice::from_ref(&file_a),
            ConflictPolicy::Fail,
        )
        .await
        .expect("copy between panels");
    assert_eq!(copy_prog.completed_items, 1);
    assert!(right.join("report.txt").exists());

    let file_b = left.join("move_me.txt");
    tokio::fs::write(&file_b, b"moved-across")
        .await
        .expect("write file_b");
    let move_prog = dual
        .move_between_panels(
            PanelId::Left,
            std::slice::from_ref(&file_b),
            ConflictPolicy::Fail,
        )
        .await
        .expect("move between panels");
    assert_eq!(move_prog.completed_items, 1);
    assert!(!file_b.exists());
    assert!(right.join("move_me.txt").exists());

    dual.navigate_panel(PanelId::Right, &left_alt)
        .await
        .expect("navigate right");
    assert_eq!(
        dual.active_path(PanelId::Right).expect("right path"),
        left_alt
    );

    dual.close_tab(PanelId::Left, tab2).expect("close tab");
    assert_eq!(dual.snapshot(PanelId::Left).expect("snap").tabs.len(), 1);
}

#[tokio::test]
async fn safe_previewer_and_favorites_stores_work_end_to_end() {
    let dir = tempfile::tempdir().expect("tempdir");
    let docs = dir.path().join("docs");
    tokio::fs::create_dir_all(&docs).await.expect("mkdir docs");
    let note = docs.join("readme.md");
    tokio::fs::write(&note, "# Atlas\nLocal-First File Manager")
        .await
        .expect("write note");

    // Previewer
    let previewer = SafeFilePreviewer::new().with_allowed_root(dir.path());
    let prev = previewer.preview(&note).await.expect("preview readme");
    assert_eq!(prev.kind, PreviewKind::Markdown);
    assert_eq!(
        prev.text.as_ref().expect("text").expose(),
        "# Atlas\nLocal-First File Manager"
    );

    // In-memory favorites
    let mem_fav = InMemoryFavoritesStore::new().with_allowed_root(dir.path());
    mem_fav
        .add_favorite("Docs", &docs)
        .await
        .expect("add mem fav");
    assert!(mem_fav.contains_favorite(&docs).await.expect("contains"));

    // Persistent JSON favorites
    let fav_file = dir.path().join("favorites.json");
    let json_fav = JsonFileFavoritesStore::new(&fav_file)
        .expect("json fav")
        .with_allowed_root(dir.path());
    json_fav
        .add_favorite("Docs", &docs)
        .await
        .expect("add json fav");
    assert!(matches!(
        json_fav.add_favorite("Docs Again", &docs).await,
        Err(AtlasError::AlreadyExists { .. })
    ));

    let reloaded = JsonFileFavoritesStore::new(&fav_file)
        .expect("reload json fav")
        .with_allowed_root(dir.path());
    assert_eq!(reloaded.list_favorites().await.expect("list").len(), 1);
}
