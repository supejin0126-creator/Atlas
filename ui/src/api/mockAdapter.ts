import type { PlatformKind, ThemeMode, UiLayoutMode } from "../utils/platform";
import type {
  AppInfoDto,
  CollectionDto,
  CollectionItemDto,
  CollectionsListDto,
  DailyLearningStatsDto,
  DbIntegrityCheckDto,
  DeleteFileResultDto,
  DirectoryListingDto,
  DualPanelStateDto,
  DuplicateGroupDto,
  FavoriteItemDto,
  FileItemDto,
  FilePreviewDto,
  FilePropertiesDto,
  GraphEdgeDto,
  GraphNodeDto,
  GraphSnapshotDto,
  HomeSummaryDto,
  IndexingProgressDto,
  IndexingVerifyDto,
  PlaybackStateDto,
  PronounceResultDto,
  QuizQuestionDto,
  RecomputeAutoLinksDto,
  SearchRebuildDto,
  SearchResponseDto,
  SettingsDto,
  SoundboardBackupDto,
  SoundboardListDto,
  SoundboardRestoreDto,
  SoundItemDto,
  SubmitAnswerResultDto,
  TagDto,
  ToggleFavoriteResultDto,
  TransferResultDto,
  VocabBackupDto,
  VocabRestoreDto,
  VocabularyDeckDto,
  VocabularyImportReportDto,
  VocabularyWordWithStatusDto,
} from "./types";

function makeError(code: string, message: string): never {
  throw { code, message };
}

/**
 * Isolated in-memory local preview adapter used only outside Tauri runtime
 * (browser preview and Vitest unit tests). Mirrors every Tauri command in #109.
 */
export function createLocalPreviewAdapter(initialPlatform: PlatformKind = "windows") {
  let theme: ThemeMode = "light";
  let layoutMode: UiLayoutMode =
    initialPlatform === "android" ? "mobile_single_panel" : "desktop_dual_panel";
  let maxConcurrency = 4;
  let maxFileSizeMb = 32;
  let indexedRoots = ["/atlas/workspace"];

  const nowIso = () => new Date().toISOString();
  const todayDate = () => new Date().toISOString().slice(0, 10);

  let files: FileItemDto[] = [
    {
      path: "/atlas/workspace/docs",
      name: "docs",
      is_dir: true,
      size_bytes: 0,
      extension: null,
      modified_at: nowIso(),
      is_hidden: false,
      is_favorite: true,
    },
    {
      path: "/atlas/workspace/architecture.md",
      name: "architecture.md",
      is_dir: false,
      size_bytes: 1420,
      extension: "md",
      modified_at: nowIso(),
      is_hidden: false,
      is_favorite: false,
    },
    {
      path: "/atlas/workspace/notes.txt",
      name: "notes.txt",
      is_dir: false,
      size_bytes: 340,
      extension: "txt",
      modified_at: nowIso(),
      is_hidden: false,
      is_favorite: false,
    },
  ];

  const fileBodies = new Map<string, string>([
    [
      "/atlas/workspace/architecture.md",
      "# Atlas Architecture\nLocal-First modular workspace in Rust + Tauri.",
    ],
    ["/atlas/workspace/notes.txt", "Local notes without cloud or AI dependency."],
  ]);

  let favorites: FavoriteItemDto[] = [
    { path: "/atlas/workspace/docs", label: "docs", is_dir: true },
  ];

  let dualPanel: DualPanelStateDto = {
    supported: initialPlatform !== "android",
    active_side: "left",
    left_tabs: [{ id: "tab-l1", title: "workspace", path: "/atlas/workspace" }],
    left_active_index: 0,
    right_tabs: [{ id: "tab-r1", title: "docs", path: "/atlas/workspace/docs" }],
    right_active_index: 0,
  };

  let nodes: GraphNodeDto[] = [
    {
      id: "node-1",
      kind: "file",
      label: "architecture.md",
      target_ref: "/atlas/workspace/architecture.md",
      x: -110,
      y: -40,
      pinned: false,
    },
    {
      id: "node-2",
      kind: "note",
      label: "Local-First Design",
      target_ref: null,
      x: 110,
      y: 45,
      pinned: false,
    },
  ];

  let edges: GraphEdgeDto[] = [
    {
      id: "edge-1",
      source_id: "node-1",
      target_id: "node-2",
      kind: "references",
      provenance: "auto",
      rule: "document_reference",
      weight: 1.0,
    },
  ];

  let collections: CollectionDto[] = [
    {
      id: "col-1",
      name: "Core Specs",
      description: "Architecture and design references",
      item_count: 1,
      created_at: nowIso(),
    },
  ];

  let collectionItems: Record<string, CollectionItemDto[]> = {
    "col-1": [
      {
        item_id: "node-1",
        item_kind: "file",
        label: "architecture.md",
        path_or_ref: "/atlas/workspace/architecture.md",
      },
    ],
  };

  let tags: TagDto[] = [
    { id: "tag-1", name: "rust", color: "#2563eb", created_at: nowIso() },
  ];

  let sounds: SoundItemDto[] = [
    {
      id: "snd-1",
      name: "Soft Chime",
      file_path: "/atlas/data/sounds/chime.mp3",
      category: "default",
      duration_ms: 104,
      volume: 0.8,
      loop_enabled: false,
      shortcut: "Ctrl+1",
      is_default: true,
      is_broken: false,
    },
  ];

  let playbackState: PlaybackStateDto = {
    mode: "concurrent",
    active_tracks: [],
    max_concurrent: 4,
  };

  let decks: VocabularyDeckDto[] = [
    {
      id: "deck-1",
      name: "Core English",
      description: "High-frequency vocabulary",
      word_count: 2,
      due_count: 1,
      created_at: nowIso(),
    },
  ];

  let words: VocabularyWordWithStatusDto[] = [
    {
      id: "word-1",
      deck_id: "deck-1",
      word: "resilient",
      meaning: "회복력 있는",
      pronunciation: "/rɪˈzɪljənt/",
      example: "A resilient local-first system.",
      part_of_speech: "adjective",
      memo: null,
      difficulty: "medium",
      status: "learning",
      streak: 1,
      wrong_count: 0,
      next_review_at: nowIso(),
      created_at: nowIso(),
    },
    {
      id: "word-2",
      deck_id: "deck-1",
      word: "ephemeral",
      meaning: "일시적인",
      pronunciation: "/ɪˈfem.ər.əl/",
      example: null,
      part_of_speech: "adjective",
      memo: null,
      difficulty: "hard",
      status: "new",
      streak: 0,
      wrong_count: 1,
      next_review_at: nowIso(),
      created_at: nowIso(),
    },
  ];

  let todayStats: DailyLearningStatsDto = {
    date: todayDate(),
    words_studied: 2,
    correct_count: 1,
    wrong_count: 1,
    accuracy_rate: 0.5,
    due_review_count: 1,
    consecutive_days: 3,
  };

  let indexing: IndexingProgressDto = {
    state: "idle",
    discovered: 3,
    processed: 3,
    skipped: 0,
    failed: 0,
    roots: indexedRoots,
    watcher_active: true,
  };

  const getAppInfo = (): AppInfoDto => ({
    version: "0.1.0",
    platform: initialPlatform,
    layout_mode: layoutMode,
    dual_panel_supported: initialPlatform !== "android",
    root_dir: "/atlas/workspace",
    data_dir: "/atlas/data",
    theme,
    ai_enabled: false,
    sync_status: {
      implemented: false,
      provider_name: "none",
      message: "Local-First v0.1.0 — multi-device sync is reserved for a future release.",
      planned_capabilities: ["encrypted_local_export", "p2p_lan_sync"],
    },
    ai_status: {
      implemented: false,
      enabled: false,
      provider_name: "none",
      message: "AI features are disabled in v0.1.0; all core features run locally without AI.",
      planned_capabilities: ["local_embedding_search", "local_summarization"],
    },
  });

  return async function handlePreviewCommand<T>(
    command: string,
    payload?: { req?: Record<string, unknown> },
  ): Promise<T> {
    const req = (payload?.req ?? {}) as Record<string, unknown>;

    switch (command) {
      case "get_app_info":
        return getAppInfo() as T;

      case "get_home_summary": {
        const summary: HomeSummaryDto = {
          app_info: getAppInfo(),
          modules: [
            { id: "atlas-storage", name: "Atlas Storage", health: "running" },
            { id: "atlas-files", name: "Atlas Files", health: "running" },
            { id: "atlas-indexer", name: "Atlas Indexer", health: "running" },
            { id: "atlas-search", name: "Atlas Search", health: "running" },
            { id: "atlas-graph", name: "Atlas Graph", health: "running" },
            { id: "atlas-soundboard", name: "Atlas Soundboard", health: "running" },
            { id: "atlas-vocabulary", name: "Atlas Vocabulary", health: "running" },
          ],
          favorites,
          recent_files: files.filter((f) => !f.is_dir),
          indexing_progress: indexing,
          stats: {
            total_files: files.length,
            total_nodes: nodes.length,
            total_edges: edges.length,
            total_collections: collections.length,
            total_tags: tags.length,
            total_sounds: sounds.length,
            total_decks: decks.length,
            total_words: words.length,
            due_words_count: words.filter((w) => w.status !== "mastered").length,
          },
          today_vocab: todayStats,
        };
        return summary as T;
      }

      case "files_list_dir": {
        const rawPath = typeof req.path === "string" ? req.path.trim() : "";
        const path = rawPath || "/atlas/workspace";
        const filterQuery = String(req.filter_query ?? "").toLowerCase();
        const filtered = files.filter((f) =>
          filterQuery ? f.name.toLowerCase().includes(filterQuery) : true,
        );
        const res: DirectoryListingDto = {
          current_path: path,
          parent_path: path === "/atlas/workspace" ? null : "/atlas/workspace",
          breadcrumbs: [
            { name: "workspace", path: "/atlas/workspace" },
            ...(path !== "/atlas/workspace"
              ? [{ name: path.split("/").pop() ?? path, path }]
              : []),
          ],
          entries: filtered,
          total_count: filtered.length,
        };
        return res as T;
      }

      case "files_preview": {
        const path = String(req.path ?? "");
        const item = files.find((f) => f.path === path);
        const body = fileBodies.get(path) ?? "Preview unavailable in browser preview mode.";
        const res: FilePreviewDto = {
          path,
          name: item?.name ?? path.split("/").pop() ?? "file",
          kind: item?.extension === "md" ? "markdown" : "text",
          size_bytes: item?.size_bytes ?? body.length,
          mime_hint: item?.extension === "md" ? "text/markdown" : "text/plain",
          text_content: body,
          truncated: false,
        };
        return res as T;
      }

      case "files_properties": {
        const path = String(req.path ?? "");
        const item = files.find((f) => f.path === path);
        if (!item) {
          makeError("not_found", `File not found: ${path}`);
        }
        const res: FilePropertiesDto = {
          path: item.path,
          name: item.name,
          is_dir: item.is_dir,
          size_bytes: item.size_bytes,
          extension: item.extension,
          modified_at: item.modified_at,
          created_at: item.modified_at,
          readonly: false,
          sha256: req.compute_hash ? "e3b0c44298fc1c149afbf4c8996fb924" : null,
        };
        return res as T;
      }

      case "files_create_dir": {
        const parent = String(req.parent_path ?? "/atlas/workspace");
        const name = String(req.name ?? "").trim();
        if (!name) makeError("validation", "Folder name must not be empty");
        const entry: FileItemDto = {
          path: `${parent}/${name}`,
          name,
          is_dir: true,
          size_bytes: 0,
          extension: null,
          modified_at: nowIso(),
          is_hidden: name.startsWith("."),
          is_favorite: false,
        };
        files = [...files, entry];
        return entry as T;
      }

      case "files_create_file": {
        const parent = String(req.parent_path ?? "/atlas/workspace");
        const name = String(req.name ?? "").trim();
        if (!name) makeError("validation", "File name must not be empty");
        const content = String(req.content ?? "");
        const ext = name.includes(".") ? name.split(".").pop() ?? null : null;
        const entry: FileItemDto = {
          path: `${parent}/${name}`,
          name,
          is_dir: false,
          size_bytes: content.length,
          extension: ext,
          modified_at: nowIso(),
          is_hidden: name.startsWith("."),
          is_favorite: false,
        };
        files = [...files, entry];
        fileBodies.set(entry.path, content);
        return entry as T;
      }

      case "files_rename": {
        const path = String(req.path ?? "");
        const newName = String(req.new_name ?? "").trim();
        if (!newName) makeError("validation", "New name must not be empty");
        const idx = files.findIndex((f) => f.path === path);
        if (idx < 0) makeError("not_found", `File not found: ${path}`);
        const parent = path.slice(0, path.lastIndexOf("/")) || "/atlas/workspace";
        const updated: FileItemDto = {
          ...files[idx],
          name: newName,
          path: `${parent}/${newName}`,
        };
        files[idx] = updated;
        return updated as T;
      }

      case "files_copy":
      case "files_move": {
        const source = String(req.source_path ?? "");
        const targetDir = String(req.target_dir ?? "/atlas/workspace");
        const name = source.split("/").pop() ?? "item";
        const res: TransferResultDto = {
          destination_path: `${targetDir}/${name}`,
          skipped: false,
        };
        return res as T;
      }

      case "files_delete": {
        if (!req.confirmed) {
          makeError("consent_required", "Explicit user consent is required to delete files.");
        }
        const path = String(req.path ?? "");
        files = files.filter((f) => f.path !== path);
        const res: DeleteFileResultDto = {
          deleted: true,
          trashed_id: req.to_trash ? "trash-1" : null,
        };
        return res as T;
      }

      case "files_list_favorites":
        return favorites as T;

      case "files_toggle_favorite": {
        const path = String(req.path ?? "");
        const exists = favorites.some((f) => f.path === path);
        if (exists) {
          favorites = favorites.filter((f) => f.path !== path);
        } else {
          favorites = [
            ...favorites,
            { path, label: String(req.label ?? path.split("/").pop() ?? path), is_dir: true },
          ];
        }
        files = files.map((f) => (f.path === path ? { ...f, is_favorite: !exists } : f));
        const res: ToggleFavoriteResultDto = { is_favorite: !exists, favorites };
        return res as T;
      }

      case "files_find_duplicates":
        return [] as DuplicateGroupDto[] as T;

      case "dual_panel_get_state":
        if (!dualPanel.supported) {
          makeError("config", "Dual Panel is not supported on Android/mobile.");
        }
        return dualPanel as T;

      case "dual_panel_open_tab": {
        const side = req.side === "right" ? "right" : "left";
        const path = String(req.path ?? "/atlas/workspace");
        const tab = {
          id: `tab-${Date.now()}`,
          title: path.split("/").pop() || "root",
          path,
        };
        if (side === "left") {
          dualPanel = {
            ...dualPanel,
            left_tabs: [...dualPanel.left_tabs, tab],
            left_active_index: dualPanel.left_tabs.length,
          };
        } else {
          dualPanel = {
            ...dualPanel,
            right_tabs: [...dualPanel.right_tabs, tab],
            right_active_index: dualPanel.right_tabs.length,
          };
        }
        return dualPanel as T;
      }

      case "dual_panel_close_tab": {
        const side = req.side === "right" ? "right" : "left";
        const idx = Number(req.index ?? 0);
        if (side === "left" && dualPanel.left_tabs.length > 1) {
          const next = dualPanel.left_tabs.filter((_, i) => i !== idx);
          dualPanel = {
            ...dualPanel,
            left_tabs: next,
            left_active_index: Math.min(dualPanel.left_active_index, next.length - 1),
          };
        } else if (side === "right" && dualPanel.right_tabs.length > 1) {
          const next = dualPanel.right_tabs.filter((_, i) => i !== idx);
          dualPanel = {
            ...dualPanel,
            right_tabs: next,
            right_active_index: Math.min(dualPanel.right_active_index, next.length - 1),
          };
        }
        return dualPanel as T;
      }

      case "dual_panel_navigate": {
        const side = req.side === "right" ? "right" : "left";
        const path = String(req.path ?? "/atlas/workspace");
        const title = path.split("/").pop() || "root";
        if (side === "left") {
          const tabs = dualPanel.left_tabs.map((t, i) =>
            i === dualPanel.left_active_index ? { ...t, path, title } : t,
          );
          dualPanel = { ...dualPanel, left_tabs: tabs };
        } else {
          const tabs = dualPanel.right_tabs.map((t, i) =>
            i === dualPanel.right_active_index ? { ...t, path, title } : t,
          );
          dualPanel = { ...dualPanel, right_tabs: tabs };
        }
        return dualPanel as T;
      }

      case "dual_panel_set_active": {
        const side = req.side === "right" ? "right" : "left";
        const tabIdx = req.tab_index !== undefined ? Number(req.tab_index) : undefined;
        dualPanel = {
          ...dualPanel,
          active_side: side,
          left_active_index:
            side === "left" && tabIdx !== undefined ? tabIdx : dualPanel.left_active_index,
          right_active_index:
            side === "right" && tabIdx !== undefined ? tabIdx : dualPanel.right_active_index,
        };
        return dualPanel as T;
      }

      case "dual_panel_transfer": {
        const source = String(req.source_path ?? "");
        const targetSide = req.source_side === "left" ? "right" : "left";
        const targetTab =
          targetSide === "left"
            ? dualPanel.left_tabs[dualPanel.left_active_index]
            : dualPanel.right_tabs[dualPanel.right_active_index];
        const res: TransferResultDto = {
          destination_path: `${targetTab.path}/${source.split("/").pop() ?? "file"}`,
          skipped: false,
        };
        return res as T;
      }

      case "graph_get_snapshot": {
        const q = String(req.query ?? "").toLowerCase();
        const maxNodes = Number(req.max_nodes ?? 300);
        const filtered = nodes.filter((n) =>
          q ? n.label.toLowerCase().includes(q) : true,
        );
        const truncated = filtered.length > maxNodes;
        const sliced = filtered.slice(0, maxNodes);
        const ids = new Set(sliced.map((n) => n.id));
        const res: GraphSnapshotDto = {
          nodes: sliced,
          edges: edges.filter((e) => ids.has(e.source_id) && ids.has(e.target_id)),
          total_nodes: filtered.length,
          total_edges: edges.length,
          truncated,
        };
        return res as T;
      }

      case "graph_create_node": {
        const node: GraphNodeDto = {
          id: `node-${Date.now()}`,
          kind: String(req.kind ?? "note"),
          label: String(req.label ?? "New Node"),
          target_ref: req.target_ref ? String(req.target_ref) : null,
          x: (nodes.length % 5) * 60 - 120,
          y: Math.floor(nodes.length / 5) * 60,
          pinned: false,
        };
        nodes = [...nodes, node];
        return node as T;
      }

      case "graph_delete_node": {
        if (!req.confirmed) makeError("consent_required", "Consent required to delete node.");
        const id = String(req.node_id ?? "");
        nodes = nodes.filter((n) => n.id !== id);
        edges = edges.filter((e) => e.source_id !== id && e.target_id !== id);
        return { deleted: true } as T;
      }

      case "graph_add_manual_edge": {
        const sourceId = String(req.source_id ?? "");
        const targetId = String(req.target_id ?? "");
        if (sourceId === targetId) makeError("validation", "Self-loop edges are not allowed.");
        const edge: GraphEdgeDto = {
          id: `edge-${Date.now()}`,
          source_id: sourceId,
          target_id: targetId,
          kind: String(req.kind ?? "user_defined"),
          provenance: "manual",
          rule: null,
          weight: 1.0,
        };
        edges = [...edges, edge];
        return edge as T;
      }

      case "graph_delete_edge": {
        if (!req.confirmed) makeError("consent_required", "Consent required to delete edge.");
        const id = String(req.edge_id ?? "");
        edges = edges.filter((e) => e.id !== id);
        return { deleted: true } as T;
      }

      case "graph_recompute_auto_links": {
        const manualCount = edges.filter((e) => e.provenance === "manual").length;
        const res: RecomputeAutoLinksDto = {
          added_edges: 0,
          removed_edges: 0,
          manual_edges_preserved: manualCount,
        };
        return res as T;
      }

      case "graph_save_layout": {
        const positions = (req.positions as Array<{
          node_id: string;
          x: number;
          y: number;
          pinned: boolean;
        }>) ?? [];
        const map = new Map(positions.map((p) => [p.node_id, p]));
        nodes = nodes.map((n) => {
          const p = map.get(n.id);
          return p ? { ...n, x: p.x, y: p.y, pinned: p.pinned } : n;
        });
        return { saved_count: positions.length } as T;
      }

      case "graph_compute_layout": {
        const res: GraphSnapshotDto = {
          nodes,
          edges,
          total_nodes: nodes.length,
          total_edges: edges.length,
          truncated: false,
        };
        return res as T;
      }

      case "search_query": {
        const q = String(req.query ?? "").toLowerCase();
        const targets = (req.targets as string[] | undefined) ?? [];
        const hits: SearchResponseDto["hits"] = [];

        for (const f of files) {
          if (q && !f.name.toLowerCase().includes(q) && !f.path.toLowerCase().includes(q)) {
            continue;
          }
          if (targets.length > 0 && !targets.includes("document_text") && !targets.includes("file_name")) {
            continue;
          }
          hits.push({
            id: `file:${f.path}`,
            target: "document_text",
            title: f.name,
            subtitle: f.path,
            path_or_ref: f.path,
            extension: f.extension,
            size_bytes: f.size_bytes,
            modified_at: f.modified_at,
            snippet: fileBodies.get(f.path) ?? null,
            score: 1.0,
          });
        }

        for (const w of words) {
          if (q && !w.word.toLowerCase().includes(q) && !w.meaning.toLowerCase().includes(q)) {
            continue;
          }
          if (targets.length > 0 && !targets.includes("vocabulary")) {
            continue;
          }
          hits.push({
            id: `vocab:${w.id}`,
            target: "vocabulary",
            title: w.word,
            subtitle: w.meaning,
            path_or_ref: w.deck_id,
            extension: null,
            size_bytes: null,
            modified_at: w.created_at,
            snippet: `${w.word} — ${w.meaning}`,
            score: 0.95,
          });
        }

        const res: SearchResponseDto = {
          query: String(req.query ?? ""),
          total_hits: hits.length,
          elapsed_ms: 2,
          hits,
        };
        return res as T;
      }

      case "search_rebuild_index": {
        const res: SearchRebuildDto = {
          indexed_documents: files.length + nodes.length + words.length,
          elapsed_ms: 5,
        };
        return res as T;
      }

      case "collections_list": {
        const res: CollectionsListDto = { collections, tags };
        return res as T;
      }

      case "collections_create": {
        const name = String(req.name ?? "").trim();
        if (!name) makeError("validation", "Collection name is required.");
        const col: CollectionDto = {
          id: `col-${Date.now()}`,
          name,
          description: req.description ? String(req.description) : null,
          item_count: 0,
          created_at: nowIso(),
        };
        collections = [...collections, col];
        collectionItems[col.id] = [];
        return col as T;
      }

      case "collections_delete": {
        if (!req.confirmed) makeError("consent_required", "Consent required to delete collection.");
        const id = String(req.id ?? "");
        collections = collections.filter((c) => c.id !== id);
        delete collectionItems[id];
        return { deleted: true } as T;
      }

      case "collections_list_items": {
        const id = String(req.collection_id ?? "");
        return (collectionItems[id] ?? []) as T;
      }

      case "collections_add_item": {
        const cid = String(req.collection_id ?? "");
        const itemId = String(req.item_id ?? "");
        const itemKind = String(req.item_kind ?? "node");
        const list = collectionItems[cid] ?? [];
        if (!list.some((i) => i.item_id === itemId)) {
          collectionItems[cid] = [
            ...list,
            { item_id: itemId, item_kind: itemKind, label: itemId, path_or_ref: null },
          ];
          collections = collections.map((c) =>
            c.id === cid ? { ...c, item_count: collectionItems[cid].length } : c,
          );
        }
        return { added: true } as T;
      }

      case "collections_remove_item": {
        const cid = String(req.collection_id ?? "");
        const itemId = String(req.item_id ?? "");
        collectionItems[cid] = (collectionItems[cid] ?? []).filter((i) => i.item_id !== itemId);
        collections = collections.map((c) =>
          c.id === cid ? { ...c, item_count: collectionItems[cid].length } : c,
        );
        return { removed: true } as T;
      }

      case "tags_create": {
        const name = String(req.name ?? "").trim();
        if (!name) makeError("validation", "Tag name is required.");
        const tag: TagDto = {
          id: `tag-${Date.now()}`,
          name,
          color: req.color ? String(req.color) : "#2563eb",
          created_at: nowIso(),
        };
        tags = [...tags, tag];
        return tag as T;
      }

      case "tags_delete": {
        if (!req.confirmed) makeError("consent_required", "Consent required to delete tag.");
        const id = String(req.id ?? "");
        tags = tags.filter((t) => t.id !== id);
        return { deleted: true } as T;
      }

      case "soundboard_list": {
        const res: SoundboardListDto = { sounds, playback_state: playbackState };
        return res as T;
      }

      case "soundboard_import_mp3": {
        const sourcePath = String(req.source_path ?? "");
        if (!sourcePath.toLowerCase().endsWith(".mp3")) {
          makeError("unsupported_format", "Only .mp3 files are supported.");
        }
        const item: SoundItemDto = {
          id: `snd-${Date.now()}`,
          name: String(req.name ?? sourcePath.split("/").pop() ?? "Sound"),
          file_path: sourcePath,
          category: req.category ? String(req.category) : null,
          duration_ms: 1200,
          volume: 1.0,
          loop_enabled: false,
          shortcut: req.shortcut ? String(req.shortcut) : null,
          is_default: false,
          is_broken: false,
        };
        sounds = [...sounds, item];
        return item as T;
      }

      case "soundboard_update": {
        const id = String(req.id ?? "");
        const idx = sounds.findIndex((s) => s.id === id);
        if (idx < 0) makeError("not_found", `Sound not found: ${id}`);
        sounds[idx] = {
          ...sounds[idx],
          name: req.name !== undefined ? String(req.name) : sounds[idx].name,
          category: req.category !== undefined ? String(req.category) : sounds[idx].category,
          volume: req.volume !== undefined ? Number(req.volume) : sounds[idx].volume,
          loop_enabled:
            req.loop_enabled !== undefined ? Boolean(req.loop_enabled) : sounds[idx].loop_enabled,
          shortcut: req.shortcut !== undefined ? String(req.shortcut) : sounds[idx].shortcut,
        };
        return sounds[idx] as T;
      }

      case "soundboard_delete": {
        if (!req.confirmed) makeError("consent_required", "Consent required to delete sound.");
        const id = String(req.id ?? "");
        sounds = sounds.filter((s) => s.id !== id);
        playbackState = {
          ...playbackState,
          active_tracks: playbackState.active_tracks.filter((t) => t.sound_id !== id),
        };
        return { deleted: true } as T;
      }

      case "soundboard_play": {
        const id = String(req.id ?? "");
        const snd = sounds.find((s) => s.id === id);
        if (!snd) makeError("not_found", `Sound not found: ${id}`);
        const track = {
          sound_id: snd.id,
          name: snd.name,
          status: "playing",
          position_ms: 0,
          duration_ms: snd.duration_ms,
          volume: snd.volume,
          loop_enabled: snd.loop_enabled,
        };
        const base =
          playbackState.mode === "exclusive"
            ? []
            : playbackState.active_tracks.filter((t) => t.sound_id !== id);
        playbackState = { ...playbackState, active_tracks: [...base, track] };
        return playbackState as T;
      }

      case "soundboard_pause": {
        const id = String(req.id ?? "");
        playbackState = {
          ...playbackState,
          active_tracks: playbackState.active_tracks.map((t) =>
            t.sound_id === id ? { ...t, status: "paused" } : t,
          ),
        };
        return playbackState as T;
      }

      case "soundboard_stop": {
        const id = String(req.id ?? "");
        playbackState = {
          ...playbackState,
          active_tracks: playbackState.active_tracks.filter((t) => t.sound_id !== id),
        };
        return playbackState as T;
      }

      case "soundboard_stop_all":
        playbackState = { ...playbackState, active_tracks: [] };
        return playbackState as T;

      case "soundboard_seek": {
        const id = String(req.id ?? "");
        const pos = Number(req.position_ms ?? 0);
        playbackState = {
          ...playbackState,
          active_tracks: playbackState.active_tracks.map((t) =>
            t.sound_id === id ? { ...t, position_ms: pos } : t,
          ),
        };
        return playbackState as T;
      }

      case "soundboard_set_volume": {
        const id = String(req.id ?? "");
        const volume = Number(req.volume ?? 1);
        sounds = sounds.map((s) => (s.id === id ? { ...s, volume } : s));
        playbackState = {
          ...playbackState,
          active_tracks: playbackState.active_tracks.map((t) =>
            t.sound_id === id ? { ...t, volume } : t,
          ),
        };
        return playbackState as T;
      }

      case "soundboard_set_mode": {
        const mode = req.mode === "exclusive" ? "exclusive" : "concurrent";
        playbackState = { ...playbackState, mode };
        return playbackState as T;
      }

      case "soundboard_trigger_shortcut": {
        const shortcut = String(req.shortcut ?? "");
        const snd = sounds.find((s) => s.shortcut === shortcut);
        if (!snd) makeError("not_found", `No sound bound to shortcut ${shortcut}`);
        return handlePreviewCommand("soundboard_play", { req: { id: snd.id } });
      }

      case "soundboard_backup": {
        const res: SoundboardBackupDto = {
          exported_count: sounds.length,
          path: String(req.destination_path ?? "/atlas/data/soundboard.json"),
        };
        return res as T;
      }

      case "soundboard_restore": {
        const res: SoundboardRestoreDto = {
          imported_count: sounds.length,
          skipped_count: 0,
          broken_links: [],
        };
        return res as T;
      }

      case "vocab_list_decks":
        return decks as T;

      case "vocab_create_deck": {
        const name = String(req.name ?? "").trim();
        if (!name) makeError("validation", "Deck name is required.");
        const deck: VocabularyDeckDto = {
          id: `deck-${Date.now()}`,
          name,
          description: req.description ? String(req.description) : null,
          word_count: 0,
          due_count: 0,
          created_at: nowIso(),
        };
        decks = [...decks, deck];
        return deck as T;
      }

      case "vocab_rename_deck": {
        const id = String(req.deck_id ?? "");
        const idx = decks.findIndex((d) => d.id === id);
        if (idx < 0) makeError("not_found", `Deck not found: ${id}`);
        decks[idx] = {
          ...decks[idx],
          name: String(req.new_name ?? decks[idx].name),
          description:
            req.new_description !== undefined
              ? String(req.new_description)
              : decks[idx].description,
        };
        return decks[idx] as T;
      }

      case "vocab_delete_deck": {
        if (!req.confirmed) makeError("consent_required", "Consent required to delete deck.");
        const id = String(req.deck_id ?? "");
        decks = decks.filter((d) => d.id !== id);
        words = words.filter((w) => w.deck_id !== id);
        return { deleted: true } as T;
      }

      case "vocab_list_words": {
        const deckId = req.deck_id ? String(req.deck_id) : null;
        const q = String(req.query ?? "").toLowerCase();
        return words.filter(
          (w) =>
            (!deckId || w.deck_id === deckId) &&
            (!q || w.word.toLowerCase().includes(q) || w.meaning.toLowerCase().includes(q)),
        ) as T;
      }

      case "vocab_add_word": {
        const deckId = String(req.deck_id ?? "");
        const word = String(req.word ?? "").trim();
        const meaning = String(req.meaning ?? "").trim();
        if (!word || !meaning) makeError("validation", "Word and meaning are required.");
        const item: VocabularyWordWithStatusDto = {
          id: `word-${Date.now()}`,
          deck_id: deckId,
          word,
          meaning,
          pronunciation: req.pronunciation ? String(req.pronunciation) : null,
          example: req.example ? String(req.example) : null,
          part_of_speech: req.part_of_speech ? String(req.part_of_speech) : null,
          memo: req.memo ? String(req.memo) : null,
          difficulty: req.difficulty ? String(req.difficulty) : null,
          status: "new",
          streak: 0,
          wrong_count: 0,
          next_review_at: nowIso(),
          created_at: nowIso(),
        };
        words = [...words, item];
        decks = decks.map((d) =>
          d.id === deckId ? { ...d, word_count: d.word_count + 1, due_count: d.due_count + 1 } : d,
        );
        return item as T;
      }

      case "vocab_update_word": {
        const id = String(req.id ?? "");
        const idx = words.findIndex((w) => w.id === id);
        if (idx < 0) makeError("not_found", `Word not found: ${id}`);
        words[idx] = {
          ...words[idx],
          word: String(req.word ?? words[idx].word),
          meaning: String(req.meaning ?? words[idx].meaning),
        };
        return words[idx] as T;
      }

      case "vocab_delete_word": {
        if (!req.confirmed) makeError("consent_required", "Consent required to delete word.");
        const id = String(req.id ?? "");
        words = words.filter((w) => w.id !== id);
        return { deleted: true } as T;
      }

      case "vocab_import_bulk": {
        const deckId = String(req.deck_id ?? "");
        const lines = String(req.raw_lines ?? "").split(/\r?\n/);
        let imported = 0;
        const invalid: number[] = [];
        lines.forEach((raw, idx) => {
          const line = raw.trim();
          if (!line) return;
          const parts = line.includes(" - ") ? line.split(" - ") : line.split(",");
          if (parts.length < 2 || !parts[0].trim() || !parts[1].trim()) {
            invalid.push(idx + 1);
            return;
          }
          words.push({
            id: `word-${Date.now()}-${idx}`,
            deck_id: deckId,
            word: parts[0].trim(),
            meaning: parts[1].trim(),
            pronunciation: null,
            example: null,
            part_of_speech: null,
            memo: null,
            difficulty: null,
            status: "new",
            streak: 0,
            wrong_count: 0,
            next_review_at: nowIso(),
            created_at: nowIso(),
          });
          imported += 1;
        });
        const rep: VocabularyImportReportDto = {
          imported_count: imported,
          duplicate_words: [],
          invalid_rows: invalid,
        };
        return rep as T;
      }

      case "vocab_import_csv":
      case "vocab_import_from_deck": {
        const rep: VocabularyImportReportDto = {
          imported_count: 0,
          duplicate_words: [],
          invalid_rows: [],
        };
        return rep as T;
      }

      case "vocab_export_csv":
        return {
          exported_count: words.length,
          path: String(req.csv_path ?? "/atlas/data/deck.csv"),
        } as T;

      case "vocab_build_quiz": {
        const deckId = String(req.deck_id ?? "");
        const mode = String(req.mode ?? "flashcard");
        const count = Number(req.count ?? 5);
        const pool = words.filter(
          (w) => w.deck_id === deckId && (mode !== "wrong_answer_review" || w.wrong_count > 0),
        );
        const allMeanings = words.map((w) => w.meaning);
        const questions: QuizQuestionDto[] = pool.slice(0, count).map((w) => ({
          vocabulary_id: w.id,
          mode,
          prompt_word: w.word,
          expected_meaning: w.meaning,
          choices:
            mode === "multiple_choice"
              ? Array.from(new Set([w.meaning, ...allMeanings])).slice(0, 4)
              : [],
        }));
        return questions as T;
      }

      case "vocab_submit_answer": {
        const id = String(req.vocabulary_id ?? "");
        const idx = words.findIndex((w) => w.id === id);
        if (idx < 0) makeError("not_found", `Word not found: ${id}`);
        const w = words[idx];
        const isCorrect =
          req.memorized !== undefined
            ? Boolean(req.memorized)
            : String(req.user_answer ?? "").trim() === w.meaning.trim();
        const nextStreak = isCorrect ? w.streak + 1 : 0;
        const nextWrong = isCorrect ? w.wrong_count : w.wrong_count + 1;
        const nextStatus = isCorrect ? (nextStreak >= 3 ? "mastered" : "learning") : "learning";
        words[idx] = {
          ...w,
          streak: nextStreak,
          wrong_count: nextWrong,
          status: nextStatus,
        };
        todayStats = {
          ...todayStats,
          words_studied: todayStats.words_studied + 1,
          correct_count: todayStats.correct_count + (isCorrect ? 1 : 0),
          wrong_count: todayStats.wrong_count + (isCorrect ? 0 : 1),
        };
        const res: SubmitAnswerResultDto = {
          vocabulary_id: w.id,
          is_correct: isCorrect,
          expected_meaning: w.meaning,
          schedule: {
            vocabulary_id: w.id,
            status: nextStatus,
            interval_days: isCorrect ? Math.max(1, nextStreak * 2) : 1,
            streak: nextStreak,
            wrong_count: nextWrong,
            next_review_at: nowIso(),
          },
        };
        return res as T;
      }

      case "vocab_daily_stats":
        return todayStats as T;

      case "vocab_pronounce_offline": {
        const res: PronounceResultDto = {
          source: "offline_platform_tts",
          backend: "offline_preview_tts",
          spoken: true,
        };
        return res as T;
      }

      case "vocab_backup": {
        const res: VocabBackupDto = {
          decks_exported: decks.length,
          words_exported: words.length,
          path: String(req.destination_path ?? "/atlas/data/vocab_backup.json"),
        };
        return res as T;
      }

      case "vocab_restore": {
        const res: VocabRestoreDto = {
          decks_created: 0,
          decks_skipped: decks.length,
          words_imported: 0,
          duplicate_words: [],
        };
        return res as T;
      }

      case "settings_get":
      case "settings_update": {
        if (command === "settings_update") {
          if (req.theme === "light" || req.theme === "dark") theme = req.theme;
          if (
            req.layout_mode === "desktop_explorer" ||
            req.layout_mode === "desktop_dual_panel" ||
            req.layout_mode === "mobile_single_panel"
          ) {
            layoutMode =
              initialPlatform === "android" ? "mobile_single_panel" : req.layout_mode;
          }
          if (req.max_concurrency !== undefined) maxConcurrency = Number(req.max_concurrency);
          if (req.max_file_size_mb !== undefined) maxFileSizeMb = Number(req.max_file_size_mb);
          if (Array.isArray(req.indexed_roots)) {
            indexedRoots = req.indexed_roots.map(String);
          }
        }
        const info = getAppInfo();
        const res: SettingsDto = {
          theme,
          layout_mode: layoutMode,
          dual_panel_supported: info.dual_panel_supported,
          platform: info.platform,
          max_concurrency: maxConcurrency,
          max_file_size_mb: maxFileSizeMb,
          indexed_roots: indexedRoots,
          ai_enabled: false,
          extensions: [
            { id: "core.markdown", name: "Markdown Extractor", version: "0.1.0", enabled: true },
          ],
          sync_status: info.sync_status,
          ai_status: info.ai_status,
          db_health: {
            integrity_ok: true,
            schema_version: 1,
            db_path: "/atlas/data/atlas.db",
          },
        };
        return res as T;
      }

      case "settings_db_integrity": {
        const res: DbIntegrityCheckDto = {
          integrity_ok: true,
          schema_version: 1,
          checked_at: nowIso(),
        };
        return res as T;
      }

      case "settings_db_backup":
        return {
          path: String(req.destination_path ?? "/atlas/data/backup.db"),
          backed_up: true,
        } as T;

      case "settings_db_restore":
        if (!req.confirmed) makeError("consent_required", "Consent required to restore DB.");
        return { restored: true, integrity_ok: true } as T;

      case "indexing_get_status":
        return indexing as T;

      case "indexing_start":
        indexing = { ...indexing, state: "running" };
        return indexing as T;

      case "indexing_pause":
        indexing = { ...indexing, state: "paused" };
        return indexing as T;

      case "indexing_resume":
        indexing = { ...indexing, state: "running" };
        return indexing as T;

      case "indexing_cancel":
        indexing = { ...indexing, state: "cancelled" };
        return indexing as T;

      case "indexing_verify": {
        const res: IndexingVerifyDto = {
          checked_files: files.length,
          missing_removed: 0,
          stale_reindexed: 0,
        };
        return res as T;
      }

      default:
        makeError("not_found", `Unknown preview command: ${command}`);
    }
  };
}
