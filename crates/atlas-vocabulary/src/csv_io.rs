//! Pure-Rust RFC 4180 CSV import/export, bulk line parser, and atomic JSON backup/restore
//! for Atlas Vocabulary (spec.md Sections 12.4 & 12.9).

use std::collections::HashSet;
use std::path::Path;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use atlas_core::{AtlasError, AtlasResult, VocabularyDeckId, VocabularyId};
use atlas_storage::{VocabularyDeckRecord, VocabularyStore};

use crate::{
    difficulty_to_u8, pos_to_slug, slug_to_pos, u8_to_difficulty, DifficultyLevel, PartOfSpeech,
    SqliteVocabularyLibrary, VocabularyCsvCodec, VocabularyDeck, VocabularyEntry,
    VocabularyImportReport,
};

/// Current schema version for JSON vocabulary backup manifests.
pub const VOCABULARY_BACKUP_VERSION: u32 = 1;

/// Standard CSV header columns exported by [`VocabularyCsvCodec::export_csv`].
pub const CSV_HEADER: &str = "word,meaning,pronunciation,example,part_of_speech,memo,difficulty";

/// Versioned local JSON backup manifest containing vocabulary decks and entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabularyBackupManifest {
    /// Backup format version (currently [`VOCABULARY_BACKUP_VERSION`]).
    pub version: u32,
    /// UTC timestamp when exported.
    pub exported_at: DateTime<Utc>,
    /// Exported vocabulary decks.
    pub decks: Vec<VocabularyDeck>,
    /// Exported vocabulary entries across all exported decks.
    pub entries: Vec<VocabularyEntry>,
}

/// Summary returned after restoring a [`VocabularyBackupManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabularyRestoreReport {
    /// Number of decks created or updated.
    pub decks_imported: usize,
    /// Number of existing decks left untouched when `overwrite_decks` is `false`.
    pub decks_skipped: usize,
    /// Number of vocabulary words imported.
    pub words_imported: u64,
    /// Duplicate words skipped during restore.
    pub duplicate_words: Vec<String>,
    /// Invalid entry indices encountered (if any).
    pub invalid_rows: Vec<usize>,
}

/// Parses bulk line-delimited vocabulary text (e.g. `word - meaning`, `word\tmeaning`,
/// `word : meaning`, or `word, meaning`) into validated entries and 1-based invalid line numbers.
#[must_use]
pub fn parse_bulk_vocabulary_lines(
    deck_id: VocabularyDeckId,
    input: &str,
) -> (Vec<VocabularyEntry>, Vec<usize>) {
    let stripped = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let mut entries = Vec::new();
    let mut invalid_lines = Vec::new();
    let now = Utc::now();

    for (idx, raw_line) in stripped.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        let split = line
            .split_once('\t')
            .or_else(|| line.split_once(" - "))
            .or_else(|| line.split_once(':'))
            .or_else(|| line.split_once(','));

        let Some((word_raw, meaning_raw)) = split else {
            invalid_lines.push(line_no);
            continue;
        };

        let word = word_raw.trim();
        let meaning = meaning_raw.trim();
        if word.is_empty() || meaning.is_empty() {
            invalid_lines.push(line_no);
            continue;
        }

        entries.push(VocabularyEntry {
            id: VocabularyId::new(),
            deck_id,
            word: word.to_owned(),
            meaning: meaning.to_owned(),
            pronunciation: None,
            example: None,
            part_of_speech: None,
            memo: None,
            difficulty: None,
            created_at: now,
        });
    }

    (entries, invalid_lines)
}

/// Parses RFC 4180 CSV text handling UTF-8 BOM, quoted commas/newlines, escaped `""`, and CRLF/LF.
///
/// Returns `(1_based_line_number, fields)` for each non-empty record.
pub fn parse_csv_records(raw: &str) -> AtlasResult<Vec<(usize, Vec<String>)>> {
    let content = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let mut records: Vec<(usize, Vec<String>)> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_field = String::new();
    let mut in_quotes = false;
    let mut field_started_quoted = false;
    let mut line_no: usize = 1;
    let mut row_start_line: usize = 1;

    let mut chars = content.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            match ch {
                '"' => {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        current_field.push('"');
                    } else {
                        in_quotes = false;
                    }
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    line_no += 1;
                    current_field.push('\n');
                }
                '\n' => {
                    line_no += 1;
                    current_field.push('\n');
                }
                other => current_field.push(other),
            }
            continue;
        }

        match ch {
            '"' if current_field.is_empty() && !field_started_quoted => {
                in_quotes = true;
                field_started_quoted = true;
            }
            ',' => {
                current_row.push(std::mem::take(&mut current_field));
                field_started_quoted = false;
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                current_row.push(std::mem::take(&mut current_field));
                field_started_quoted = false;
                if current_row.iter().any(|f| !f.trim().is_empty()) {
                    records.push((row_start_line, std::mem::take(&mut current_row)));
                } else {
                    current_row.clear();
                }
                line_no += 1;
                row_start_line = line_no;
            }
            '\n' => {
                current_row.push(std::mem::take(&mut current_field));
                field_started_quoted = false;
                if current_row.iter().any(|f| !f.trim().is_empty()) {
                    records.push((row_start_line, std::mem::take(&mut current_row)));
                } else {
                    current_row.clear();
                }
                line_no += 1;
                row_start_line = line_no;
            }
            other => current_field.push(other),
        }
    }

    if in_quotes {
        return Err(AtlasError::Validation(format!(
            "unclosed quoted CSV field starting at line {row_start_line}"
        )));
    }

    if !current_field.is_empty() || !current_row.is_empty() {
        current_row.push(current_field);
        if current_row.iter().any(|f| !f.trim().is_empty()) {
            records.push((row_start_line, current_row));
        }
    }

    Ok(records)
}

/// Formats a single RFC 4180 CSV row, quoting fields containing commas, quotes, or newlines.
#[must_use]
pub fn format_csv_row(fields: &[&str]) -> String {
    let mut out = String::new();
    for (idx, field) in fields.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let needs_quote = field.contains(',')
            || field.contains('"')
            || field.contains('\n')
            || field.contains('\r');
        if needs_quote {
            out.push('"');
            for ch in field.chars() {
                if ch == '"' {
                    out.push_str("\"\"");
                } else {
                    out.push(ch);
                }
            }
            out.push('"');
        } else {
            out.push_str(field);
        }
    }
    out
}

/// Parses CSV text into validated [`VocabularyEntry`] rows plus 1-based invalid row numbers.
pub fn parse_vocabulary_csv(
    deck_id: VocabularyDeckId,
    raw: &str,
) -> AtlasResult<(Vec<VocabularyEntry>, Vec<usize>)> {
    let records = parse_csv_records(raw)?;
    let mut entries = Vec::new();
    let mut invalid_rows = Vec::new();
    let now = Utc::now();

    let mut iter = records.into_iter().peekable();
    // Skip header row when first two columns match `word` and `meaning` (case-insensitive)
    if let Some((_, first_fields)) = iter.peek() {
        if first_fields.len() >= 2
            && first_fields[0].trim().eq_ignore_ascii_case("word")
            && first_fields[1].trim().eq_ignore_ascii_case("meaning")
        {
            iter.next();
        }
    }

    for (line_no, fields) in iter {
        if fields.len() < 2 {
            invalid_rows.push(line_no);
            continue;
        }
        let word = fields[0].trim();
        let meaning = fields[1].trim();
        if word.is_empty() || meaning.is_empty() {
            invalid_rows.push(line_no);
            continue;
        }

        let opt_field = |i: usize| -> Option<String> {
            fields
                .get(i)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };

        let part_of_speech = match opt_field(4) {
            None => None,
            Some(ref s) => match parse_pos_input(s) {
                Some(pos) => Some(pos),
                None => {
                    invalid_rows.push(line_no);
                    continue;
                }
            },
        };

        let difficulty = match opt_field(6) {
            None => None,
            Some(ref s) => match parse_difficulty_input(s) {
                Some(diff) => Some(diff),
                None => {
                    invalid_rows.push(line_no);
                    continue;
                }
            },
        };

        entries.push(VocabularyEntry {
            id: VocabularyId::new(),
            deck_id,
            word: word.to_owned(),
            meaning: meaning.to_owned(),
            pronunciation: opt_field(2),
            example: opt_field(3),
            part_of_speech,
            memo: opt_field(5),
            difficulty,
            created_at: now,
        });
    }

    Ok((entries, invalid_rows))
}

fn parse_pos_input(raw: &str) -> Option<PartOfSpeech> {
    let lower = raw.trim().to_ascii_lowercase();
    slug_to_pos(&lower)
}

fn parse_difficulty_input(raw: &str) -> Option<DifficultyLevel> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "easy" => Some(DifficultyLevel::Easy),
        "medium" => Some(DifficultyLevel::Medium),
        "hard" => Some(DifficultyLevel::Hard),
        other => other
            .parse::<u8>()
            .ok()
            .filter(|v| (1..=5).contains(v))
            .map(u8_to_difficulty),
    }
}

#[async_trait]
impl VocabularyCsvCodec for SqliteVocabularyLibrary {
    async fn import_csv(
        &self,
        deck_id: VocabularyDeckId,
        csv_path: &Path,
    ) -> AtlasResult<VocabularyImportReport> {
        validate_local_file_path(csv_path, "csv_path")?;

        let exists = tokio::fs::try_exists(csv_path)
            .await
            .map_err(|e| AtlasError::io("checking CSV file existence", e))?;
        if !exists {
            return Err(AtlasError::NotFound {
                entity: "CsvFile".to_owned(),
                id: csv_path.display().to_string(),
            });
        }

        let raw = tokio::fs::read_to_string(csv_path)
            .await
            .map_err(|e| AtlasError::io("reading vocabulary CSV file", e))?;

        let (entries, mut invalid_rows) = parse_vocabulary_csv(deck_id, &raw)?;
        let mut report = self.add_words_batch(deck_id, &entries).await?;

        // `parse_vocabulary_csv` already validates every entry and records 1-based CSV line
        // numbers in `invalid_rows`; avoid mixing slice indices from `add_words_batch`.
        invalid_rows.sort_unstable();
        invalid_rows.dedup();
        report.invalid_rows = invalid_rows;

        tracing::info!(
            imported = report.imported_count,
            duplicates = report.duplicate_words.len(),
            invalid = report.invalid_rows.len(),
            "imported vocabulary CSV"
        );
        Ok(report)
    }

    async fn export_csv(&self, deck_id: VocabularyDeckId, csv_path: &Path) -> AtlasResult<u64> {
        validate_local_file_path(csv_path, "csv_path")?;

        // Verify deck exists before writing
        if self.get_deck(deck_id).await?.is_none() {
            return Err(AtlasError::NotFound {
                entity: "VocabularyDeck".to_owned(),
                id: deck_id.to_string(),
            });
        }

        let words = self.list_words(deck_id).await?;
        let mut out = String::new();
        out.push_str(CSV_HEADER);
        out.push('\n');

        for entry in &words {
            let pos = entry.part_of_speech.map(pos_to_slug).unwrap_or("");
            let diff_str = entry
                .difficulty
                .map(|d| difficulty_to_u8(d).to_string())
                .unwrap_or_default();
            let row = format_csv_row(&[
                &entry.word,
                &entry.meaning,
                entry.pronunciation.as_deref().unwrap_or(""),
                entry.example.as_deref().unwrap_or(""),
                pos,
                entry.memo.as_deref().unwrap_or(""),
                &diff_str,
            ]);
            out.push_str(&row);
            out.push('\n');
        }

        atomic_write_text(csv_path, &out, true).await?;
        let count = words.len() as u64;
        tracing::info!(exported = count, "exported vocabulary deck to CSV");
        Ok(count)
    }
}

/// Exports all decks and words from `library` to a versioned local JSON backup manifest.
pub async fn export_vocabulary_backup(
    library: &SqliteVocabularyLibrary,
    destination: &Path,
    overwrite: bool,
) -> AtlasResult<VocabularyBackupManifest> {
    validate_local_file_path(destination, "destination")?;

    let decks = library.list_decks().await?;
    let mut entries = Vec::new();
    for deck in &decks {
        let mut deck_words = library.list_words(deck.id).await?;
        entries.append(&mut deck_words);
    }

    let manifest = VocabularyBackupManifest {
        version: VOCABULARY_BACKUP_VERSION,
        exported_at: Utc::now(),
        decks,
        entries,
    };

    let serialized = serde_json::to_string_pretty(&manifest)
        .map_err(|e| AtlasError::Storage(format!("serializing vocabulary backup failed: {e}")))?;

    atomic_write_text(destination, &serialized, overwrite).await?;
    tracing::info!(
        decks = manifest.decks.len(),
        entries = manifest.entries.len(),
        "exported vocabulary JSON backup"
    );
    Ok(manifest)
}

/// Restores decks and vocabulary words from a versioned JSON backup manifest into `library`.
pub async fn import_vocabulary_backup(
    library: &SqliteVocabularyLibrary,
    source: &Path,
    overwrite_decks: bool,
) -> AtlasResult<VocabularyRestoreReport> {
    validate_local_file_path(source, "source")?;

    let exists = tokio::fs::try_exists(source)
        .await
        .map_err(|e| AtlasError::io("checking vocabulary backup existence", e))?;
    if !exists {
        return Err(AtlasError::NotFound {
            entity: "VocabularyBackup".to_owned(),
            id: source.display().to_string(),
        });
    }

    let raw = tokio::fs::read_to_string(source)
        .await
        .map_err(|e| AtlasError::io("reading vocabulary backup file", e))?;
    let manifest: VocabularyBackupManifest = serde_json::from_str(&raw)
        .map_err(|e| AtlasError::Storage(format!("corrupt vocabulary backup JSON: {e}")))?;

    if manifest.version != VOCABULARY_BACKUP_VERSION {
        return Err(AtlasError::UnsupportedFormat(format!(
            "unsupported vocabulary backup version {} (expected {VOCABULARY_BACKUP_VERSION})",
            manifest.version
        )));
    }

    // Validate all decks and entries before mutating storage
    let mut valid_deck_ids = HashSet::new();
    for deck in &manifest.decks {
        if deck.name.trim().is_empty() {
            return Err(AtlasError::Validation(
                "backup manifest contains deck with empty name".to_owned(),
            ));
        }
        if !valid_deck_ids.insert(deck.id) {
            return Err(AtlasError::Validation(format!(
                "backup manifest contains duplicate deck_id {}",
                deck.id
            )));
        }
    }
    for entry in &manifest.entries {
        entry.validate()?;
        if !valid_deck_ids.contains(&entry.deck_id) {
            return Err(AtlasError::Validation(format!(
                "backup entry references unknown deck_id {}",
                entry.deck_id
            )));
        }
    }

    let mut decks_imported = 0_usize;
    let mut decks_skipped = 0_usize;
    let mut skipped_deck_ids = HashSet::new();

    for deck in &manifest.decks {
        let already_exists = library.get_deck(deck.id).await?.is_some();
        if already_exists && !overwrite_decks {
            decks_skipped += 1;
            skipped_deck_ids.insert(deck.id);
            continue;
        }
        library
            .storage()
            .upsert_deck(&VocabularyDeckRecord {
                id: deck.id,
                name: deck.name.clone(),
                description: deck.description.clone(),
                created_at: deck.created_at,
            })
            .await?;
        decks_imported += 1;
    }

    let mut words_imported = 0_u64;
    let mut duplicate_words = Vec::new();
    let mut invalid_rows = Vec::new();

    for deck in &manifest.decks {
        if skipped_deck_ids.contains(&deck.id) {
            continue;
        }
        let deck_entries: Vec<VocabularyEntry> = manifest
            .entries
            .iter()
            .filter(|e| e.deck_id == deck.id)
            .cloned()
            .collect();
        if deck_entries.is_empty() {
            continue;
        }
        let report = library.add_words_batch(deck.id, &deck_entries).await?;
        words_imported += report.imported_count;
        duplicate_words.extend(report.duplicate_words);
        invalid_rows.extend(report.invalid_rows);
    }

    tracing::info!(
        decks_imported,
        decks_skipped,
        words_imported,
        "restored vocabulary JSON backup"
    );

    Ok(VocabularyRestoreReport {
        decks_imported,
        decks_skipped,
        words_imported,
        duplicate_words,
        invalid_rows,
    })
}

fn validate_local_file_path(path: &Path, field: &str) -> AtlasResult<()> {
    if path.as_os_str().is_empty() {
        return Err(AtlasError::Validation(format!(
            "path '{field}' must not be empty"
        )));
    }
    if path.to_string_lossy().contains('\0') {
        return Err(AtlasError::PathViolation(format!(
            "path '{field}' contains NUL byte"
        )));
    }
    Ok(())
}

async fn atomic_write_text(destination: &Path, content: &str, overwrite: bool) -> AtlasResult<()> {
    let exists = tokio::fs::try_exists(destination)
        .await
        .map_err(|e| AtlasError::io("checking destination file existence", e))?;
    if exists && !overwrite {
        return Err(AtlasError::AlreadyExists {
            entity: "File".to_owned(),
            id: destination.display().to_string(),
        });
    }

    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| AtlasError::io("creating destination directory", e))?;
        }
    }

    let token = Uuid::new_v4();
    let tmp_path = destination.with_extension(format!("atlas.{token}.tmp"));
    let bak_path = destination.with_extension(format!("atlas.{token}.bak"));

    if let Err(e) = tokio::fs::write(&tmp_path, content).await {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(AtlasError::io("writing temporary file", e));
    }

    if let Err(first_err) = tokio::fs::rename(&tmp_path, destination).await {
        if !exists {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(AtlasError::io("committing file", first_err));
        }
        tokio::fs::rename(destination, &bak_path)
            .await
            .map_err(|e| AtlasError::io("backing up existing file", e))?;
        if let Err(swap_err) = tokio::fs::rename(&tmp_path, destination).await {
            let _ = tokio::fs::rename(&bak_path, destination).await;
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(AtlasError::io("replacing destination file", swap_err));
        }
        let _ = tokio::fs::remove_file(&bak_path).await;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rfc4180_csv_with_bom_quotes_newlines_and_invalid_rows() {
        let deck_id = VocabularyDeckId::new();
        let csv = "\u{FEFF}word,meaning,pronunciation,example,part_of_speech,memo,difficulty\r\n\
                   resilient,\"회복력 있는, 탄력적인\",/rɪˈzɪljənt/,\"He said \"\"stay resilient\"\"\nAlways.\",adjective,note,medium\r\n\
                   broken_only_word\r\n\
                   ,missing_word\r\n\
                   ephemeral,일시적인,,,,memo2,5\r\n";

        let (entries, invalid) = parse_vocabulary_csv(deck_id, csv).expect("parse csv");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].word, "resilient");
        assert_eq!(entries[0].meaning, "회복력 있는, 탄력적인");
        assert_eq!(
            entries[0].example.as_deref(),
            Some("He said \"stay resilient\"\nAlways.")
        );
        assert_eq!(entries[0].part_of_speech, Some(PartOfSpeech::Adjective));
        assert_eq!(entries[0].difficulty, Some(DifficultyLevel::Medium));

        assert_eq!(entries[1].word, "ephemeral");
        assert_eq!(entries[1].difficulty, Some(DifficultyLevel::Hard));

        // Broken rows are reported with 1-based line numbers
        assert_eq!(invalid, vec![4, 5]);
    }

    #[test]
    fn parses_bulk_vocabulary_lines_and_reports_invalid_lines() {
        let deck_id = VocabularyDeckId::new();
        let bulk = "\u{FEFF}apple - 사과\nbanana\t바나나\ncherry: 체리\ninvalid_line_without_sep\n";
        let (entries, invalid) = parse_bulk_vocabulary_lines(deck_id, bulk);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].word, "apple");
        assert_eq!(entries[0].meaning, "사과");
        assert_eq!(entries[1].word, "banana");
        assert_eq!(entries[2].word, "cherry");
        assert_eq!(invalid, vec![4]);
    }
}
