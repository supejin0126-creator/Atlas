# Atlas Architecture (`v0.1.0`)

Atlas is organized as a modular Rust Cargo workspace with a headless runtime bridge, a Tauri v2 desktop/mobile shell, and a Vite + React + TypeScript frontend.

## 1. Workspace Crate Map

| Path | Role |
|---|---|
| `crates/atlas-core` | Core runtime (`AppState`, `AppConfig`), `AtlasError` + panic/error isolation (`isolate_sync`, `isolate_async`), async `EventBus`, `Module` trait & `ModuleRegistry`, bounded `TaskScheduler`, typed UUID IDs, and security primitives (`ConsentToken`, `Redacted<T>`, `validate_within_root`). |
| `crates/atlas-storage` | Local SQLite persistence (`SqliteStorage` with WAL, `foreign_keys = ON`, `synchronous = FULL`), transactional versioned migrations (`v0 → v1` covering all 13 entities + `collection_items` + `extracted_contents`), checked `codec.rs`, repositories (`MetadataStore`, `ContentStore`, `GraphStore`, `IndexJobStore`, `SoundStore`, `VocabularyStore`), and rollback-safe `backup`/`restore`. |
| `crates/atlas-files` | Local file operations (`LocalFileExplorer`, `LocalFileService` with managed cross-platform trash, all 4 `ConflictPolicy` modes, streaming SHA-256, duplicate detection, cancellable batch progress), desktop-only `DualPanelState`, bounded `SafeFilePreviewer`, and `FavoritesStore` (`InMemory` + atomic `JsonFile`). |
| `crates/atlas-indexer` | Platform-aware `LocalFileDiscoverer` (OS exclusions, `AndroidUserScoped` roots, symlink-cycle prevention), read-only `LocalMetadataExtractor` & bounded `PlainTextContentExtractor` / `ContentExtractorRegistry`, `LocalIndexingController` (Semaphore concurrency bound, pause/resume/cancel, incremental skip, `verify_index_state`), and `FilesystemWatcher` (`notify`). |
| `crates/atlas-search` | Local Tantivy v0.22 full-text search (`TantivySearchEngine`, `AtlasSearchSchema` with English word + 1..3 CJK/Korean n-gram tokenizers), defensive `query_parser.rs` & UTF-8-safe snippet builder, compound filters, 6 sort orders, `SearchIndexSink` integration, and `rebuild_index` from SQLite. |
| `crates/atlas-graph` | `SqliteGraphService` (`NodeManager`, `EdgeManager`, `GraphLayoutStore`, `GraphIndexSink`), deterministic AI-free `LocalAutoLinkEngine` (all 7 `AutoLinkRule` rules with provenance and strict `EdgeOrigin::Manual` protection), and spatial-grid `compute_layout_2d` + progressive `select_visible_subgraph`. |
| `crates/atlas-soundboard` | Zero-unsafe pure-Rust `mp3_probe.rs` (ID3v2 + MPEG Layer III frame validation & duration estimator), `SqliteSoundLibrary` (`ReferenceOriginal` / `CopyToLibrary`, broken-link detection, consent-gated delete), `SoundboardPlayer` (`Concurrent`/`Exclusive` modes, pluggable `AudioOutputBackend` + `HeadlessAudioBackend`), and atomic JSON manifest `backup.rs`. |
| `crates/atlas-vocabulary` | `SqliteVocabularyLibrary`, `SimpleSrsEngine` & `LocalLearningEngine` (all 5 `StudyMode`s, atomic review+schedule persistence, daily stats & streak), `LocalPronunciationService` (strictly offline), and RFC 4180 `csv_io.rs` + bulk line parser + atomic JSON backup/restore. |
| `crates/atlas-extensions` | Versioned extension manifest contracts, execution policy & MIT license compatibility checks, plus disabled-by-default Future Sync and Future Local AI stubs. |
| `crates/atlas-bridge` | Headless `AtlasRuntime` facade wiring all domain crates into JSON-serializable `snake_case` DTOs and IPC command handlers, testable without a GUI/WebView. |
| `src-tauri` | Tauri v2 desktop & mobile shell (`atlas-tauri`) exposing 81 `#[tauri::command]` handlers to the WebView, enforcing least-privilege `capabilities/default.json` and CSP, and serving `../ui/dist`. |
| `ui` | Vite + React + TypeScript frontend (`atlas-ui`) implementing the Light/Dark design system, platform layout policy, typed `AtlasClient` (`@tauri-apps/api/core` `invoke` + isolated local preview adapter), and all 10 screens. |

## 2. Data Flow & IPC Architecture

```text
ui/ (React + TypeScript, 10 screens)
  │  AtlasClient -> @tauri-apps/api/core invoke(cmd, { req })
  ▼
src-tauri/ (Tauri v2 Shell, 81 #[tauri::command] handlers)
  │  delegates to Arc<AtlasRuntime>
  ▼
crates/atlas-bridge/ (AtlasRuntime + path confinement + consent checks)
  ├── atlas-files / atlas-indexer / atlas-search / atlas-graph
  ├── atlas-soundboard / atlas-vocabulary / atlas-extensions
  └── atlas-storage (SQLite WAL) + Tantivy local index
```

## 3. Storage & Concurrency Boundaries

- **Original Files vs. Atlas Metadata**: User files remain untouched on disk. SQLite stores metadata, graph links, soundboard records, vocabulary decks, learning schedules, and settings; Tantivy stores the rebuildable search index.
- **Non-Blocking Async Execution**: All blocking filesystem, SQLite, hashing, MP3 probing, and Tantivy operations run on Tokio's blocking pool (`spawn_blocking`) so UI and async executor threads stay responsive.
- **Cross-Platform Portability**: Zero `unsafe` code (`unsafe_code = "forbid"` workspace-wide). Android builds (`aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`) compile cleanly without desktop-only assumptions.

## 4. Security Model

- **Path Confinement**: Every filesystem-touching IPC command validates paths via `atlas_core::validate_within_root` (rejecting empty paths, `..` traversal, NUL bytes, Windows drive prefixes/ADS, and escaping/dangling symlinks). Write commands additionally block overwriting the live SQLite database and its `-wal`/`-shm`/`-journal` sidecars.
- **Explicit Consent**: All destructive actions (file deletion, node/edge/collection/tag/sound/deck/word deletion, DB restore) require explicit user confirmation (`ConsentToken::require_confirmed` / `confirmed: true`).
- **Privacy in Logs**: Extracted document contents and previews are wrapped in `Redacted<T>` or excluded from `tracing::` spans and events.
- **License Hygiene**: All workspace crates and external Rust/npm dependencies are audited for MIT compatibility (zero GPL/AGPL-only dependencies).
