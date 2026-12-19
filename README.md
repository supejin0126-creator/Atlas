# Atlas (`v0.1.0`)

Atlas is a **Local-First, AI-independent, cross-platform** workspace combining a local file manager, personal knowledge management (PKM) system, unified full-text search engine, 2D knowledge graph, local MP3 soundboard, and English vocabulary trainer with spaced repetition (SRS).

Built with **Rust**, **Tauri v2**, **SQLite**, **Tantivy**, and **React + TypeScript** for **Windows**, **Linux**, and **Android**.

## Core Principles

- **Local-First**: All core features run 100% offline using local files, local SQLite storage, and a local Tantivy search index—zero cloud account or central server required.
- **AI-Independent**: Search, indexing, automatic knowledge-graph linking, soundboard, and vocabulary SRS are implemented with deterministic local algorithms. Future local AI integration (`atlas-extensions`) is explicitly disabled in `v0.1.0`.
- **Data Safety**: Original user files are never modified by indexing or previews. Destructive operations require explicit user confirmation (`ConsentToken`), and SQLite backups support integrity verification and rollback-safe restore.
- **Platform-Appropriate UI**: Desktop (Windows/Linux) supports Explorer and Dual Panel layouts; Android/mobile strictly enforces single-panel navigation with touch-friendly (`>= 44px`) controls.

## Features & 10 UI Screens

1. **Home** (`HomeScreen`) — Workspace overview, module health, favorites, indexing status, and daily vocabulary progress.
2. **Files** (`FilesScreen`) — Explorer with breadcrumbs, sort/filter, safe bounded previews, SHA-256 properties, favorites, duplicate detection, and consent-gated trash/delete.
3. **Dual Panel** (`DualPanelScreen`, Desktop only) — Independent Left/Right multi-tab panes with cross-panel Copy/Move and conflict policies (`rename`, `skip`, `overwrite`).
4. **Knowledge Graph** (`KnowledgeGraphScreen`) — Interactive 2D `<canvas>` with pan/zoom, progressive node capping, 7 deterministic auto-link rules with provenance, and protected user manual edges.
5. **Search** (`SearchScreen`) — Unified Tantivy search across all 11 targets (files, paths, extensions, extracted text, notes, graph nodes, tags, collections, English/Korean vocabulary), compound filters, 6 sort orders, and index rebuild.
6. **Collections & Tags** (`CollectionsScreen`) — Curated collections, tags, and item membership management.
7. **Soundboard** (`SoundboardScreen`) — Built-in & custom `.mp3` import (`ReferenceOriginal` or `CopyToLibrary`), play/pause/stop/stop-all/seek/volume/loop, `Concurrent` vs `Exclusive` modes, shortcuts, broken-link detection, and JSON manifest backup/restore.
8. **Vocabulary** (`VocabularyScreen`) — Decks CRUD, direct/bulk/CSV/existing-deck import, English+Korean search, 5 study modes (`Flashcard`, `MultipleChoice`, `Subjective`, `Random`, `WrongAnswerReview`), SRS scheduling, daily stats/streak, offline pronunciation, CSV export, and JSON backup/restore.
9. **Indexing Monitor** (`IndexingScreen`) — Start/pause/resume/cancel indexing jobs, live progress & isolated error counts, filesystem watcher status, and periodic index verification.
10. **Settings** (`SettingsScreen`) — Light/Dark theme, platform layout mode, indexing limits, SQLite integrity check/backup/restore, extensions list, and disabled Future AI/Sync status.

## Quickstart & Quality Gates

See [docs/dev-environment.md](docs/dev-environment.md) for toolchain and Android SDK/NDK setup, [docs/user-guide.md](docs/user-guide.md) for feature usage, and [docs/architecture.md](docs/architecture.md) for workspace architecture.

> **Windows PowerShell Note**: If your checkout path contains a semicolon (`;`), always wrap paths in single quotes (e.g. `Set-Location 'D:\a\파일관리;자'`).

```powershell
# 1. Frontend (ui/)
Set-Location 'ui'
npm ci
npm run typecheck
npm test
npm run build
Set-Location '..'

# 2. Rust Workspace Quality Gates
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace
cargo test --workspace

# 3. Android Cross-Compilation Check (with NDK env vars per docs/dev-environment.md)
cargo check --workspace --all-targets --target aarch64-linux-android
```

## License

Atlas is licensed under the **MIT License**. See [LICENSE](LICENSE) for full text. All Rust and npm dependencies are verified MIT-compatible (zero GPL/AGPL-only dependencies).
