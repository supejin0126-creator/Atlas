# Atlas `v0.1.0` Release Checklist (Phase 9 Stabilization)

This document records the verified Quality Gates, cross-platform target checks, security & performance verification, MIT license audit, and Definition of Done matrix for **Atlas `v0.1.0`** (`spec.md` Sections 17–23).

---

## 1. Automated Verification Summary

### 1.1 Rust Workspace Gates (`x86_64-pc-windows-msvc` host)

| Gate | Command | Result |
|---|---|---|
| Formatting | `cargo fmt --all -- --check` | PASS (exit 0) |
| Lints (zero warnings) | `cargo clippy --workspace --all-targets -- -D warnings` | PASS (exit 0) |
| Workspace build | `cargo build --workspace` | PASS (exit 0) |
| Workspace tests | `cargo test --workspace` | **93 passed, 0 failed, 0 ignored** |

### 1.2 Per-Crate Verified Test Counts

| Crate | Unit Tests | Integration Tests | Total |
|---|---:|---:|---:|
| `atlas-core` | 7 | 0 | 7 |
| `atlas-storage` | 9 | 6 (`storage_phase1`) | 15 |
| `atlas-files` | 9 | 7 (`files_phase2`) | 16 |
| `atlas-indexer` | 5 | 4 (`indexer_phase3`) | 9 |
| `atlas-search` | 6 | 4 (`search_phase4`) | 10 |
| `atlas-graph` | 6 | 3 (`graph_phase5`) | 9 |
| `atlas-soundboard` | 6 | 3 (`soundboard_phase6`) | 9 |
| `atlas-vocabulary` | 6 | 3 (`vocabulary_phase7`) | 9 |
| `atlas-extensions` | 2 | 0 | 2 |
| `atlas-bridge` | 0 | 6 (`bridge_phase8`: 3, `release_phase9`: 3) | 6 |
| `atlas-tauri` (`src-tauri`) | 1 | 0 | 1 |
| **Rust Total** | **57** | **36** | **93** |

### 1.3 Frontend UI Gates (`ui/`)

| Gate | Command | Result |
|---|---|---|
| TypeScript check | `npm --prefix ui run typecheck` | PASS (0 errors) |
| Unit & contract tests | `npm --prefix ui test` | **6 passed, 0 failed** (`ui/tests/atlasUi.test.ts`) |
| Production bundle | `npm --prefix ui run build` | PASS (`ui/dist/` emitted cleanly) |

**Grand Total Automated Tests:** **99 passed, 0 failed** (93 Rust + 6 Vitest).

---

## 2. Cross-Platform Target & CI Verification

### 2.1 Local Cross-Compilation Targets (Android NDK `27.3.13750724`, API 24)

| Target Triple | Command | Result |
|---|---|---|
| `x86_64-pc-windows-msvc` (host) | `cargo build --workspace` & `cargo test --workspace` | PASS (exit 0) |
| `aarch64-linux-android` | `cargo check --workspace --all-targets --target aarch64-linux-android` | PASS (exit 0) |
| `armv7-linux-androideabi` | `cargo check --workspace --all-targets --target armv7-linux-androideabi` | PASS (exit 0) |
| `x86_64-linux-android` | `cargo check --workspace --all-targets --target x86_64-linux-android` | PASS (exit 0) |

### 2.2 CI Matrix Coverage (`.github/workflows/ci.yml`)

- `ui` (`ubuntu-latest`): `npm --prefix ui ci`, `typecheck`, `test`, `build` (gates downstream Rust jobs via `needs: [ui]`).
- `fmt` (`ubuntu-latest`): `cargo fmt --all -- --check`.
- `clippy` (`ubuntu-latest`, `windows-latest`): builds `ui/dist/` and runs `cargo clippy --workspace --all-targets -- -D warnings`.
- `test` (`ubuntu-latest`, `windows-latest`): builds `ui/dist/`, `cargo build --workspace`, and `cargo test --workspace`.
- `android-check` (`ubuntu-latest`): builds `ui/dist/`, configures NDK LLVM clang toolchain, and runs `cargo check --workspace --all-targets --target aarch64-linux-android`.

---

## 3. Security & Performance Verification (`spec.md` Sec 17 & 18)

### 3.1 Security Invariants Verified

- **Root confinement & traversal blocking (`spec.md` 17.1 & 17.3):** All file-system and backup/import/export IPC commands (`files_*`, `dual_panel_*`, `indexing_start`, `soundboard_import_mp3`, `soundboard_backup`, `soundboard_restore`, `vocab_import_csv`, `vocab_export_csv`, `vocab_backup`, `vocab_restore`, `settings_db_backup`, `settings_db_restore`) reject empty paths, NUL bytes, `..` traversal, symlink escapes, and out-of-root paths with `path_violation`.
- **Live database protection:** Write/restore commands explicitly forbid targeting the live SQLite database or its `-wal` / `-shm` / `-journal` sidecars (case-insensitive on Windows).
- **Persisted settings sanitization:** `atlas.indexer.roots` loaded from SQLite (including after `settings_db_restore`) is re-validated via `validate_within_root(root_dir, ...)` and re-checked in `indexing_start`.
- **Explicit user consent (`spec.md` 2.4, 17.4):** All 9 destructive IPC commands (`files_delete`, `graph_delete_node`, `graph_delete_edge`, `collections_delete`, `tags_delete`, `soundboard_delete`, `vocab_delete_deck`, `vocab_delete_word`, `settings_db_restore`) enforce `ConsentToken` (`confirmed: true`) and return `consent_required` otherwise.
- **Soundboard manifest pre-validation:** `import_library_manifest` validates all entries (non-empty names, valid MP3 format, unique IDs and shortcuts) before mutating SQLite so malformed manifests cannot leave partial imports.
- **Extension policy & redaction:** `InMemoryExtensionHost` rejects unverified, API-incompatible, ungranted-permission, and non-MIT-compatible plugins; `Redacted<T>` strips sensitive user content from `Debug`/`Display` logs.
- **Tauri v2 least privilege:** `src-tauri/capabilities/default.json` grants `core:default` only, and `src-tauri/tauri.conf.json` enforces strict CSP.

### 3.2 Performance Stabilization (`spec.md` Sec 18)

- **Batched Tantivy indexing commits:** `SearchIndexSink::index_file_staged` + `SearchIndexSink::flush` stage bulk indexing documents into Tantivy and commit/reload once per batch job instead of per file, enabling 500-file indexing + graph population + 200-word vocabulary bulk import + concurrent async queries (`search_query`, `files_list_dir`, `vocab_list_words`, `graph_compute_layout`, `get_home_summary`) to complete in **~5.2s** end-to-end (`crates/atlas-bridge/tests/release_phase9.rs`).
- **Progressive 2D graph rendering:** `graph_get_snapshot` caps visible nodes (default 250) and reports `total_nodes` + `truncated` cleanly on 500+ node graphs.
- **Atomic copy/move conflict status:** `LocalFileService::copy_entry_outcome` and `move_entry_outcome` report `skipped` directly from conflict resolution without caller-side `try_exists` TOCTOU races.

---

## 4. MIT License Audit (`spec.md` Sec 22)

- **Repository license:** `LICENSE` present at repository root (`MIT License`, `Cargo.toml` workspace `license = "MIT"`).
- **Rust dependencies (`cargo metadata --format-version 1`):** **508 total packages** (11 workspace crates + 497 external crates), **0** GPL/AGPL-only or unlicensed crates. All transitive crates are MIT-compatible (`MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `CC0-1.0`, `0BSD`, `Unlicense`, `Unicode-3.0`, `MPL-2.0`, or multi-licensed including `MIT`).
- **Frontend npm dependencies (`ui/package-lock.json`):** **154 packages**, **0** copyleft-only packages (`Apache-2.0`, `Apache-2.0 OR MIT`, `BSD-3-Clause`, `CC-BY-4.0`, `ISC`, `MIT`).

---

## 5. `v0.1.0` Definition of Done Matrix (`spec.md` Sec 21)

| # | Requirement (`spec.md` Sec 21) | Verification Evidence | Status |
|---:|---|---|---|
| 1 | Core features run without internet connectivity | Local-First SQLite + Tantivy + offline TTS + zero cloud APIs (`release_phase9.rs`, `bridge_phase8.rs`) | PASS |
| 2 | Basic file management operations | `atlas-files` (16 tests) + `bridge_phase8.rs` + `release_phase9.rs` (create/copy/move/rename/delete/trash/preview/hash/duplicates/favorites) | PASS |
| 3 | Explorer and Dual Panel support (Desktop only; single-panel Mobile) | `atlas-files` + `bridge_phase8.rs` (`android_platform_strictly_disables_dual_panel`) + `ui/tests/atlasUi.test.ts` | PASS |
| 4 | Automatic indexing of accessible local areas | `atlas-indexer` (9 tests) + `release_phase9.rs` (500-file batch job) | PASS |
| 5 | Content search across supported formats | `atlas-search` (10 tests) + `bridge_phase8.rs` + `release_phase9.rs` | PASS |
| 6 | Automatic index reconciliation on file changes | `atlas-indexer` watcher + `indexing_verify` tested in `indexer_phase3.rs` & `release_phase9.rs` | PASS |
| 7 | 2D Knowledge Graph rendering & layout | `atlas-graph` (9 tests) + `ui/src/utils/graphCanvas.ts` + `KnowledgeGraphScreen.tsx` + `release_phase9.rs` | PASS |
| 8 | Automatic and protected manual links | `atlas-graph` + `bridge_phase8.rs` + `release_phase9.rs` (manual edges preserved across auto-recompute) | PASS |
| 9 | Database backup and restore | `atlas-storage` (15 tests) + `bridge_phase8.rs` + `release_phase9.rs` (consent-gated restore, integrity check, settings/search reload) | PASS |
| 10 | All core features operate without AI | `ai_enabled == false`, `ai_status.implemented == false`, `atlas-extensions` + `release_phase9.rs` | PASS |
| 11 | MP3 registration and playback | `atlas-soundboard` (9 tests) + `bridge_phase8.rs` + `release_phase9.rs` (`reference_original` & `copy_to_library`, broken-link detection) | PASS |
| 12 | Soundboard playback controls | Play/pause/resume/stop/stop_all/seek/volume/loop/concurrent & exclusive modes/shortcuts tested in `soundboard_phase6.rs` & `release_phase9.rs` | PASS |
| 13 | Vocabulary deck creation and management | `atlas-vocabulary` (9 tests) + `bridge_phase8.rs` + `release_phase9.rs` (4 import paths, CSV/JSON backup & restore) | PASS |
| 14 | Multiple-choice and subjective study modes | All 5 modes (`flashcard`, `multiple_choice`, `subjective`, `random`, `wrong_answer_review`) tested in `vocabulary_phase7.rs` & `release_phase9.rs` | PASS |
| 15 | Wrong-answer tracking and spaced repetition (SRS) | `LocalLearningEngine` wrong-answer review & SRS schedule verified in `vocabulary_phase7.rs` & `release_phase9.rs` | PASS |
| 16 | Learning history persistence | SQLite persistence & reopen verified across shutdown/re-bootstrap in `release_phase9.rs` | PASS |
| 17 | Windows, Linux, and Android build & test | Host Windows build/tests + 3 Android NDK target checks (`aarch64`/`armv7`/`x86_64`) + `.github/workflows/ci.yml` (`ubuntu-latest`, `windows-latest`, Android) | PASS |
| 18 | MIT License and user documentation | `LICENSE`, `README.md`, `docs/user-guide.md`, `docs/architecture.md`, `docs/release-checklist.md` | PASS |
