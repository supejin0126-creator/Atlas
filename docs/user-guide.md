# Atlas User Guide (`v0.1.0`)

Welcome to **Atlas**, a local-first workspace for managing files, knowledge, search, soundboard audio, and English vocabulary without cloud or AI dependencies.

## 1. Navigation & Themes

- Use the left sidebar (or top bar on mobile) or keyboard shortcuts (`Alt+1` through `Alt+0`) to switch between screens.
- Toggle **Light Mode / Dark Mode** from the top bar or **Settings**.
- **Desktop (Windows/Linux)** exposes both **Files** (Explorer) and **Dual Panel**.
- **Android / Mobile viewports** automatically switch to single-panel mode and hide Dual Panel for touch-friendly navigation.

## 2. Files & Dual Panel

- **Explorer (`Files`)**: Browse folders via breadcrumbs, sort by Name/Size/Modified/Extension, filter by substring or hidden toggle, create files/folders, rename items, star favorites, and inspect properties (including SHA-256 hashes) and safe bounded previews.
- **Duplicate Scan**: Click **Find Duplicates** to group identical files by size and SHA-256 hash.
- **Safe Deletion**: Deleting any file requires explicit confirmation in the consent dialog and moves items to Atlas's managed trash by default so they can be restored.
- **Dual Panel (Desktop only)**: Open multiple tabs in the Left and Right panes independently and Copy or Move entries across panes using your selected conflict policy (`Rename`, `Skip`, or `Overwrite`).

## 3. Indexing Monitor

- Open **Indexing** to monitor automatic discovery, metadata extraction, and content extraction.
- Use **Start**, **Pause**, **Resume**, and **Cancel** to control background indexing jobs.
- Single-file read/format errors are isolated and counted under **Failed (Isolated)** without halting the job or altering your original files.
- Click **Verify Index State** to reconcile any filesystem changes missed while the watcher was inactive.

## 4. Unified Search

- Open **Search** to query filenames, paths, extensions, extracted document text, notes, graph nodes, tags, collections, and English/Korean vocabulary together.
- Supports `"exact phrases"`, `-excluded` terms, inline `ext:md` / `.rs` hints, `target:vocabulary` directives, compound filters, and 6 sort orders (`Relevance`, `Newest`, `Oldest`, `Largest`, `Smallest`, `Title A–Z`).
- Click **Rebuild Search Index** anytime to reconstruct the local Tantivy index from SQLite.

## 5. 2D Knowledge Graph & Collections

- **Knowledge Graph**: Pan by dragging the canvas, zoom with the mouse wheel or **Zoom +/-** buttons, and click any node to inspect its connections.
- **Auto vs. Manual Links**: Automatic links display their generating rule badge (`FolderHierarchy`, `CommonTag`, `DocumentReference`, `IdenticalFileHash`, `ExplicitLink`, `UserRule`, `TextSimilarity`). User-created **Manual** edges are permanently protected and are never deleted when clicking **Recompute Auto-Links**.
- Click **Run 2D Layout** to recompute deterministic coordinates and **Save Layout** to persist positions across restarts.
- **Collections & Tags**: Group related nodes into named collections and organize items with tags.

## 6. Soundboard (Local MP3)

- Import local `.mp3` clips using either **Reference Original** (links directly without copying) or **Copy to Library** (stores a managed copy inside Atlas's sound library).
- Play, pause, stop, **Stop All**, adjust per-sound volume (`0–100%`), toggle loop playback, bind unique keyboard shortcuts, and switch between **Concurrent** (bounded multi-voice) and **Exclusive** playback modes.
- If a referenced original MP3 is moved or deleted, Atlas flags it with a **Missing Source** badge instead of crashing.
- Use **Backup Manifest** / **Restore Manifest** to export or restore your soundboard library configuration.

## 7. English Vocabulary & Spaced Repetition (SRS)

- Create and manage decks, then register words via:
  1. **Direct Add** (Word + Korean Meaning)
  2. **Bulk Lines** (`word - meaning`, tab, colon, or comma separated)
  3. **CSV Import/Export** (RFC 4180 UTF-8 with BOM/quoted fields, reporting duplicates and 1-based invalid line numbers)
  4. **Copy from Existing Deck**
- Practice across all 5 study modes: **Flashcard**, **Multiple Choice**, **Subjective**, **Random**, and **Wrong-Answer Review**.
- Each review updates the word's SRS state (`New → Learning → DueForReview → Mastered`), resetting to `Learning` on wrong answers, and updates daily accuracy and consecutive study streaks.
- Click **Speak** to trigger strictly offline pronunciation (local audio assets or OS offline TTS).
- Use **Backup JSON** / **Restore JSON** to back up or restore all decks and words.

## 8. Settings, Database Safety & Future Horizons

- Under **Settings**, run **Check Integrity** (`PRAGMA integrity_check`), create consistent local SQLite backups (**Backup DB**), or restore from a verified backup (**Restore DB**, consent-gated with automatic rollback on failure).
- **Local AI** and **Multi-Device Sync** are explicitly disabled in `v0.1.0`—all core Atlas functionality operates locally without them.
