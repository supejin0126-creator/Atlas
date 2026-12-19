//! SQLite-backed vocabulary deck and word management (spec.md 12.2, 12.3, 12.4, 12.9).

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;

use atlas_core::{AtlasError, AtlasResult, ConsentToken, VocabularyDeckId, VocabularyId};
use atlas_storage::{SqliteStorage, VocabularyDeckRecord, VocabularyRecord, VocabularyStore};

use crate::{
    DifficultyLevel, PartOfSpeech, VocabularyDeck, VocabularyEntry, VocabularyImportReport,
    VocabularyLibrary,
};

/// Required [`ConsentToken`] action string for [`VocabularyLibrary::delete_deck`].
pub const DELETE_DECK_CONSENT_ACTION: &str = "delete_vocabulary_deck";

/// Required [`ConsentToken`] action string for [`VocabularyLibrary::delete_word`].
pub const DELETE_WORD_CONSENT_ACTION: &str = "delete_vocabulary_word";

/// Local vocabulary deck & word library backed by [`SqliteStorage`].
#[derive(Debug, Clone)]
pub struct SqliteVocabularyLibrary {
    storage: SqliteStorage,
    write_lock: Arc<tokio::sync::Mutex<()>>,
}

impl SqliteVocabularyLibrary {
    /// Creates a new vocabulary library backed by `storage`.
    #[must_use]
    pub fn new(storage: SqliteStorage) -> Self {
        Self {
            storage,
            write_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Returns a reference to the underlying [`SqliteStorage`].
    #[must_use]
    pub fn storage(&self) -> &SqliteStorage {
        &self.storage
    }

    /// Retrieves a deck by ID.
    pub async fn get_deck(&self, id: VocabularyDeckId) -> AtlasResult<Option<VocabularyDeck>> {
        Ok(self.storage.get_deck(id).await?.map(record_to_deck))
    }

    /// Lists all vocabulary decks ordered chronologically.
    pub async fn list_decks(&self) -> AtlasResult<Vec<VocabularyDeck>> {
        Ok(self
            .storage
            .list_decks()
            .await?
            .into_iter()
            .map(record_to_deck)
            .collect())
    }

    /// Renames a deck and optionally updates its description.
    pub async fn rename_deck(
        &self,
        deck_id: VocabularyDeckId,
        new_name: String,
        new_description: Option<Option<String>>,
    ) -> AtlasResult<VocabularyDeck> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err(AtlasError::Validation(
                "vocabulary deck name must not be empty".to_owned(),
            ));
        }
        let mut rec =
            self.storage
                .get_deck(deck_id)
                .await?
                .ok_or_else(|| AtlasError::NotFound {
                    entity: "VocabularyDeck".to_owned(),
                    id: deck_id.to_string(),
                })?;
        rec.name = trimmed.to_owned();
        if let Some(desc_opt) = new_description {
            rec.description = desc_opt.and_then(|d| {
                let t = d.trim();
                (!t.is_empty()).then(|| t.to_owned())
            });
        }
        self.storage.upsert_deck(&rec).await?;
        Ok(record_to_deck(rec))
    }

    /// Retrieves a vocabulary entry by ID.
    pub async fn get_word(&self, id: VocabularyId) -> AtlasResult<Option<VocabularyEntry>> {
        Ok(self.storage.get_vocabulary(id).await?.map(record_to_entry))
    }

    /// Lists all words belonging to `deck_id`.
    pub async fn list_words(&self, deck_id: VocabularyDeckId) -> AtlasResult<Vec<VocabularyEntry>> {
        Ok(self
            .storage
            .list_vocabulary_by_deck(deck_id)
            .await?
            .into_iter()
            .map(record_to_entry)
            .collect())
    }

    /// Updates an existing vocabulary entry after validating required fields.
    pub async fn update_word(&self, entry: &VocabularyEntry) -> AtlasResult<()> {
        entry.validate()?;
        let _guard = self.write_lock.lock().await;
        if self.storage.get_vocabulary(entry.id).await?.is_none() {
            return Err(AtlasError::NotFound {
                entity: "Vocabulary".to_owned(),
                id: entry.id.to_string(),
            });
        }
        let mut normalized = entry.clone();
        normalized.word = entry.word.trim().to_owned();
        normalized.meaning = entry.meaning.trim().to_owned();
        let rec = entry_to_record(&normalized);
        self.storage.upsert_vocabulary(&rec).await
    }

    /// Validates, deduplicates (both against existing deck words and within the batch),
    /// and atomically inserts a batch of words into `deck_id` (spec.md 12.4).
    pub async fn add_words_batch(
        &self,
        deck_id: VocabularyDeckId,
        entries: &[VocabularyEntry],
    ) -> AtlasResult<VocabularyImportReport> {
        let _guard = self.write_lock.lock().await;
        if self.storage.get_deck(deck_id).await?.is_none() {
            return Err(AtlasError::NotFound {
                entity: "VocabularyDeck".to_owned(),
                id: deck_id.to_string(),
            });
        }

        let existing = self.storage.list_vocabulary_by_deck(deck_id).await?;
        let mut seen_words: HashSet<String> = existing
            .into_iter()
            .map(|r| r.word.trim().to_lowercase())
            .collect();

        let mut valid_records: Vec<VocabularyRecord> = Vec::new();
        let mut duplicate_words: Vec<String> = Vec::new();
        let mut invalid_rows: Vec<usize> = Vec::new();

        for (idx, entry) in entries.iter().enumerate() {
            let row_num = idx + 1;
            if entry.validate().is_err() {
                invalid_rows.push(row_num);
                continue;
            }
            let normalized_word = entry.word.trim().to_lowercase();
            if !seen_words.insert(normalized_word) {
                duplicate_words.push(entry.word.trim().to_owned());
                continue;
            }
            let mut normalized = entry.clone();
            normalized.deck_id = deck_id;
            normalized.word = entry.word.trim().to_owned();
            normalized.meaning = entry.meaning.trim().to_owned();
            valid_records.push(entry_to_record(&normalized));
        }

        let imported_count = if valid_records.is_empty() {
            0
        } else {
            self.storage.upsert_vocabulary_batch(&valid_records).await? as u64
        };

        Ok(VocabularyImportReport {
            imported_count,
            duplicate_words,
            invalid_rows,
        })
    }

    /// Copies unique words from `source_deck_id` into `target_deck_id` (spec.md 12.4 method #4).
    pub async fn import_from_deck(
        &self,
        source_deck_id: VocabularyDeckId,
        target_deck_id: VocabularyDeckId,
    ) -> AtlasResult<VocabularyImportReport> {
        if self.storage.get_deck(source_deck_id).await?.is_none() {
            return Err(AtlasError::NotFound {
                entity: "VocabularyDeck".to_owned(),
                id: source_deck_id.to_string(),
            });
        }
        let source_words = self.list_words(source_deck_id).await?;
        let cloned: Vec<VocabularyEntry> = source_words
            .into_iter()
            .map(|mut w| {
                w.id = VocabularyId::new();
                w.deck_id = target_deck_id;
                w.created_at = Utc::now();
                w
            })
            .collect();
        self.add_words_batch(target_deck_id, &cloned).await
    }
}

#[async_trait]
impl VocabularyLibrary for SqliteVocabularyLibrary {
    async fn create_deck(
        &self,
        name: String,
        description: Option<String>,
    ) -> AtlasResult<VocabularyDeck> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(AtlasError::Validation(
                "vocabulary deck name must not be empty".to_owned(),
            ));
        }
        let clean_desc = description.and_then(|d| {
            let t = d.trim();
            (!t.is_empty()).then(|| t.to_owned())
        });
        let rec = VocabularyDeckRecord {
            id: VocabularyDeckId::new(),
            name: trimmed.to_owned(),
            description: clean_desc,
            created_at: Utc::now(),
        };
        self.storage.upsert_deck(&rec).await?;
        Ok(record_to_deck(rec))
    }

    async fn delete_deck(
        &self,
        deck_id: VocabularyDeckId,
        consent: &ConsentToken,
    ) -> AtlasResult<()> {
        consent.require_confirmed(DELETE_DECK_CONSENT_ACTION)?;
        let deleted = self.storage.delete_deck(deck_id).await?;
        if !deleted {
            return Err(AtlasError::NotFound {
                entity: "VocabularyDeck".to_owned(),
                id: deck_id.to_string(),
            });
        }
        Ok(())
    }

    async fn add_word(&self, entry: &VocabularyEntry) -> AtlasResult<()> {
        entry.validate()?;
        let _guard = self.write_lock.lock().await;
        let mut normalized = entry.clone();
        normalized.word = entry.word.trim().to_owned();
        normalized.meaning = entry.meaning.trim().to_owned();
        let rec = entry_to_record(&normalized);
        self.storage.upsert_vocabulary(&rec).await
    }

    async fn delete_word(&self, id: VocabularyId, consent: &ConsentToken) -> AtlasResult<()> {
        consent.require_confirmed(DELETE_WORD_CONSENT_ACTION)?;
        let deleted = self.storage.delete_vocabulary(id).await?;
        if !deleted {
            return Err(AtlasError::NotFound {
                entity: "Vocabulary".to_owned(),
                id: id.to_string(),
            });
        }
        Ok(())
    }

    async fn search_words(
        &self,
        deck_id: Option<VocabularyDeckId>,
        query: &str,
    ) -> AtlasResult<Vec<VocabularyEntry>> {
        let needle = query.trim().to_lowercase();
        let all_records = if let Some(did) = deck_id {
            self.storage.list_vocabulary_by_deck(did).await?
        } else {
            let decks = self.storage.list_decks().await?;
            let mut acc = Vec::new();
            for deck in decks {
                acc.extend(self.storage.list_vocabulary_by_deck(deck.id).await?);
            }
            acc
        };

        let mut matched = Vec::new();
        for rec in all_records {
            if !needle.is_empty() {
                let in_word = rec.word.to_lowercase().contains(&needle);
                let in_meaning = rec.meaning.to_lowercase().contains(&needle);
                let in_example = rec
                    .example
                    .as_deref()
                    .is_some_and(|e| e.to_lowercase().contains(&needle));
                if !(in_word || in_meaning || in_example) {
                    continue;
                }
            }
            matched.push(record_to_entry(rec));
        }
        Ok(matched)
    }
}

pub(crate) fn record_to_deck(rec: VocabularyDeckRecord) -> VocabularyDeck {
    VocabularyDeck {
        id: rec.id,
        name: rec.name,
        description: rec.description,
        created_at: rec.created_at,
    }
}

pub(crate) fn entry_to_record(entry: &VocabularyEntry) -> VocabularyRecord {
    VocabularyRecord {
        id: entry.id,
        deck_id: entry.deck_id,
        word: entry.word.clone(),
        meaning: entry.meaning.clone(),
        pronunciation: entry.pronunciation.clone(),
        example: entry.example.clone(),
        part_of_speech: entry.part_of_speech.map(|p| pos_to_slug(p).to_owned()),
        memo: entry.memo.clone(),
        difficulty: entry.difficulty.map(difficulty_to_u8),
        created_at: entry.created_at,
    }
}

pub(crate) fn record_to_entry(rec: VocabularyRecord) -> VocabularyEntry {
    VocabularyEntry {
        id: rec.id,
        deck_id: rec.deck_id,
        word: rec.word,
        meaning: rec.meaning,
        pronunciation: rec.pronunciation,
        example: rec.example,
        part_of_speech: rec.part_of_speech.as_deref().and_then(slug_to_pos),
        memo: rec.memo,
        difficulty: rec.difficulty.map(u8_to_difficulty),
        created_at: rec.created_at,
    }
}

/// Converts [`PartOfSpeech`] to its canonical storage slug.
#[must_use]
pub const fn pos_to_slug(pos: PartOfSpeech) -> &'static str {
    match pos {
        PartOfSpeech::Noun => "noun",
        PartOfSpeech::Verb => "verb",
        PartOfSpeech::Adjective => "adjective",
        PartOfSpeech::Adverb => "adverb",
        PartOfSpeech::Preposition => "preposition",
        PartOfSpeech::Conjunction => "conjunction",
        PartOfSpeech::Phrase => "phrase",
        PartOfSpeech::Other => "other",
    }
}

/// Parses a part-of-speech slug (case-insensitive) into [`PartOfSpeech`].
#[must_use]
pub fn slug_to_pos(slug: &str) -> Option<PartOfSpeech> {
    match slug.trim().to_ascii_lowercase().as_str() {
        "noun" | "n" => Some(PartOfSpeech::Noun),
        "verb" | "v" => Some(PartOfSpeech::Verb),
        "adjective" | "adj" => Some(PartOfSpeech::Adjective),
        "adverb" | "adv" => Some(PartOfSpeech::Adverb),
        "preposition" | "prep" => Some(PartOfSpeech::Preposition),
        "conjunction" | "conj" => Some(PartOfSpeech::Conjunction),
        "phrase" | "idiom" => Some(PartOfSpeech::Phrase),
        "other" => Some(PartOfSpeech::Other),
        _ => None,
    }
}

/// Maps [`DifficultyLevel`] into the SQLite `1..=5` difficulty integer.
#[must_use]
pub const fn difficulty_to_u8(diff: DifficultyLevel) -> u8 {
    match diff {
        DifficultyLevel::Easy => 1,
        DifficultyLevel::Medium => 3,
        DifficultyLevel::Hard => 5,
    }
}

/// Maps a SQLite `1..=5` difficulty integer back to [`DifficultyLevel`].
#[must_use]
pub const fn u8_to_difficulty(val: u8) -> DifficultyLevel {
    match val {
        0..=2 => DifficultyLevel::Easy,
        3 => DifficultyLevel::Medium,
        _ => DifficultyLevel::Hard,
    }
}
