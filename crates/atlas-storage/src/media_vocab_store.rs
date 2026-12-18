//! SQLite repository traits and implementations for Soundboard and Vocabulary entities.
//!
//! Covers `sounds`, `vocabulary_decks`, `vocabulary`, `learning_records`, and
//! `learning_schedules` (spec.md Sections 6.2, 6.4, 11.3, 12.2, 12.6, 12.7).
//!
//! All upsert operations use `INSERT ... ON CONFLICT(...) DO UPDATE` rather than
//! `INSERT OR REPLACE` so foreign-key `ON DELETE CASCADE` children are never
//! accidentally dropped during updates.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row};

use atlas_core::{
    AtlasError, AtlasResult, LearningRecordId, SoundId, VocabularyDeckId, VocabularyId,
};

use crate::codec::{
    bool_to_sql, format_timestamp, i64_to_u32, i64_to_u64, map_sqlite_err, opt_i64_to_u64,
    opt_u64_to_i64, parse_id, parse_opt_difficulty, parse_timestamp, path_to_sql, sql_to_bool,
    sql_to_path, u32_to_i64, u64_to_i64, validate_difficulty, validate_non_empty,
    validate_schedule_status, validate_study_mode,
};
use crate::database::SqliteStorage;
use crate::entities::{
    LearningRecord, LearningScheduleRecord, SoundRecord, VocabularyDeckRecord, VocabularyRecord,
};

/// Repository contract for Soundboard audio metadata (`sounds` table).
#[async_trait]
pub trait SoundStore: Send + Sync {
    /// Inserts a new sound record or updates an existing record with the same ID.
    async fn upsert_sound(&self, sound: &SoundRecord) -> AtlasResult<()>;

    /// Atomically inserts or updates a batch of sound records inside one transaction.
    ///
    /// Returns the number of records processed.
    async fn upsert_sounds_batch(&self, sounds: &[SoundRecord]) -> AtlasResult<usize>;

    /// Retrieves a sound record by its identifier.
    async fn get_sound(&self, id: SoundId) -> AtlasResult<Option<SoundRecord>>;

    /// Lists sounds optionally filtered by category and/or favorite status.
    async fn list_sounds(
        &self,
        category: Option<&str>,
        favorites_only: bool,
    ) -> AtlasResult<Vec<SoundRecord>>;

    /// Looks up a sound by its unique keyboard shortcut string.
    async fn find_sound_by_shortcut(&self, shortcut: &str) -> AtlasResult<Option<SoundRecord>>;

    /// Updates the favorite marker for a sound record.
    async fn set_sound_favorite(&self, id: SoundId, is_favorite: bool) -> AtlasResult<()>;

    /// Deletes a sound record by ID, returning `true` if a row was removed.
    async fn delete_sound(&self, id: SoundId) -> AtlasResult<bool>;
}

/// Repository contract for Vocabulary decks, entries, review logs, and SRS schedules.
#[async_trait]
pub trait VocabularyStore: Send + Sync {
    /// Inserts or updates a vocabulary deck without cascading deletion of its words.
    async fn upsert_deck(&self, deck: &VocabularyDeckRecord) -> AtlasResult<()>;

    /// Retrieves a vocabulary deck by ID.
    async fn get_deck(&self, id: VocabularyDeckId) -> AtlasResult<Option<VocabularyDeckRecord>>;

    /// Lists all vocabulary decks ordered by creation time ascending.
    async fn list_decks(&self) -> AtlasResult<Vec<VocabularyDeckRecord>>;

    /// Deletes a vocabulary deck (cascading to its words, records, and schedules).
    async fn delete_deck(&self, id: VocabularyDeckId) -> AtlasResult<bool>;

    /// Inserts or updates a vocabulary entry without cascading deletion of its learning history.
    async fn upsert_vocabulary(&self, item: &VocabularyRecord) -> AtlasResult<()>;

    /// Atomically inserts or updates a batch of vocabulary entries in a single transaction.
    async fn upsert_vocabulary_batch(&self, items: &[VocabularyRecord]) -> AtlasResult<usize>;

    /// Retrieves a vocabulary entry by ID.
    async fn get_vocabulary(&self, id: VocabularyId) -> AtlasResult<Option<VocabularyRecord>>;

    /// Lists all vocabulary entries belonging to a deck ordered by creation time ascending.
    async fn list_vocabulary_by_deck(
        &self,
        deck_id: VocabularyDeckId,
    ) -> AtlasResult<Vec<VocabularyRecord>>;

    /// Deletes a vocabulary entry (cascading to its learning records and schedule).
    async fn delete_vocabulary(&self, id: VocabularyId) -> AtlasResult<bool>;

    /// Appends an immutable vocabulary learning review outcome.
    async fn insert_learning_record(&self, record: &LearningRecord) -> AtlasResult<()>;

    /// Lists all learning records for a vocabulary item ordered chronologically.
    async fn list_learning_records(
        &self,
        vocabulary_id: VocabularyId,
    ) -> AtlasResult<Vec<LearningRecord>>;

    /// Lists distinct vocabulary IDs that have at least one incorrect learning record,
    /// optionally scoped to a specific deck.
    async fn list_wrong_vocabulary_ids(
        &self,
        deck_id: Option<VocabularyDeckId>,
    ) -> AtlasResult<Vec<VocabularyId>>;

    /// Inserts or updates the spaced-repetition schedule for a vocabulary item.
    async fn upsert_learning_schedule(&self, schedule: &LearningScheduleRecord) -> AtlasResult<()>;

    /// Retrieves the spaced-repetition schedule for a vocabulary item.
    async fn get_learning_schedule(
        &self,
        vocabulary_id: VocabularyId,
    ) -> AtlasResult<Option<LearningScheduleRecord>>;

    /// Lists learning schedules whose `next_review_at <= as_of`, ordered by due time ascending.
    async fn list_due_schedules(
        &self,
        as_of: DateTime<Utc>,
        limit: Option<usize>,
    ) -> AtlasResult<Vec<LearningScheduleRecord>>;

    /// Atomically records a review outcome and updates its SRS schedule in one transaction.
    async fn record_review_with_schedule(
        &self,
        record: &LearningRecord,
        schedule: &LearningScheduleRecord,
    ) -> AtlasResult<()>;
}

// ---------------------------------------------------------------------------
// Internal validation & SQL helpers
// ---------------------------------------------------------------------------

fn normalize_optional_shortcut(shortcut: Option<&str>) -> AtlasResult<Option<String>> {
    match shortcut {
        None => Ok(None),
        Some(raw) => {
            let trimmed = validate_non_empty(raw, "shortcut")?;
            Ok(Some(trimmed.to_owned()))
        }
    }
}

fn upsert_sound_with_conn(conn: &Connection, sound: &SoundRecord) -> AtlasResult<()> {
    let name = validate_non_empty(&sound.name, "sounds.name")?;
    let file_path = path_to_sql(&sound.file_path, "sounds.file_path")?;
    let size_bytes = u64_to_i64(sound.size_bytes, "sounds.size_bytes")?;
    let duration_ms = opt_u64_to_i64(sound.duration_ms, "sounds.duration_ms")?;
    let shortcut = normalize_optional_shortcut(sound.shortcut.as_deref())?;
    let registered_at = format_timestamp(&sound.registered_at);

    conn.execute(
        "INSERT INTO sounds (
             id, name, file_path, is_copied_to_library, size_bytes, duration_ms,
             category, description, is_favorite, shortcut, registered_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(id) DO UPDATE SET
             name = excluded.name,
             file_path = excluded.file_path,
             is_copied_to_library = excluded.is_copied_to_library,
             size_bytes = excluded.size_bytes,
             duration_ms = excluded.duration_ms,
             category = excluded.category,
             description = excluded.description,
             is_favorite = excluded.is_favorite,
             shortcut = excluded.shortcut,
             registered_at = excluded.registered_at",
        params![
            sound.id.to_string(),
            name,
            file_path,
            bool_to_sql(sound.is_copied_to_library),
            size_bytes,
            duration_ms,
            sound.category.as_deref(),
            sound.description.as_deref(),
            bool_to_sql(sound.is_favorite),
            shortcut,
            registered_at,
        ],
    )
    .map_err(|e| map_sqlite_err("upserting sound record", e))?;
    Ok(())
}

fn decode_sound_row(row: &Row<'_>) -> rusqlite::Result<AtlasResult<SoundRecord>> {
    let id_raw: String = row.get(0)?;
    let name: String = row.get(1)?;
    let file_path_raw: String = row.get(2)?;
    let is_copied_raw: i64 = row.get(3)?;
    let size_raw: i64 = row.get(4)?;
    let duration_raw: Option<i64> = row.get(5)?;
    let category: Option<String> = row.get(6)?;
    let description: Option<String> = row.get(7)?;
    let is_favorite_raw: i64 = row.get(8)?;
    let shortcut: Option<String> = row.get(9)?;
    let registered_raw: String = row.get(10)?;

    Ok((|| {
        Ok(SoundRecord {
            id: parse_id(&id_raw, "sounds.id")?,
            name,
            file_path: sql_to_path(file_path_raw, "sounds.file_path")?,
            is_copied_to_library: sql_to_bool(is_copied_raw, "sounds.is_copied_to_library")?,
            size_bytes: i64_to_u64(size_raw, "sounds.size_bytes")?,
            duration_ms: opt_i64_to_u64(duration_raw, "sounds.duration_ms")?,
            category,
            description,
            is_favorite: sql_to_bool(is_favorite_raw, "sounds.is_favorite")?,
            shortcut,
            registered_at: parse_timestamp(&registered_raw, "sounds.registered_at")?,
        })
    })())
}

fn upsert_deck_with_conn(conn: &Connection, deck: &VocabularyDeckRecord) -> AtlasResult<()> {
    let name = validate_non_empty(&deck.name, "vocabulary_decks.name")?;
    let created_at = format_timestamp(&deck.created_at);

    conn.execute(
        "INSERT INTO vocabulary_decks (id, name, description, created_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET
             name = excluded.name,
             description = excluded.description,
             created_at = excluded.created_at",
        params![
            deck.id.to_string(),
            name,
            deck.description.as_deref(),
            created_at,
        ],
    )
    .map_err(|e| map_sqlite_err("upserting vocabulary deck", e))?;
    Ok(())
}

fn decode_deck_row(row: &Row<'_>) -> rusqlite::Result<AtlasResult<VocabularyDeckRecord>> {
    let id_raw: String = row.get(0)?;
    let name: String = row.get(1)?;
    let description: Option<String> = row.get(2)?;
    let created_raw: String = row.get(3)?;

    Ok((|| {
        Ok(VocabularyDeckRecord {
            id: parse_id(&id_raw, "vocabulary_decks.id")?,
            name,
            description,
            created_at: parse_timestamp(&created_raw, "vocabulary_decks.created_at")?,
        })
    })())
}

fn upsert_vocabulary_with_conn(conn: &Connection, item: &VocabularyRecord) -> AtlasResult<()> {
    let word = validate_non_empty(&item.word, "vocabulary.word")?;
    let meaning = validate_non_empty(&item.meaning, "vocabulary.meaning")?;
    let difficulty = validate_difficulty(item.difficulty)?;
    let created_at = format_timestamp(&item.created_at);

    conn.execute(
        "INSERT INTO vocabulary (
             id, deck_id, word, meaning, pronunciation, example,
             part_of_speech, memo, difficulty, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET
             deck_id = excluded.deck_id,
             word = excluded.word,
             meaning = excluded.meaning,
             pronunciation = excluded.pronunciation,
             example = excluded.example,
             part_of_speech = excluded.part_of_speech,
             memo = excluded.memo,
             difficulty = excluded.difficulty,
             created_at = excluded.created_at",
        params![
            item.id.to_string(),
            item.deck_id.to_string(),
            word,
            meaning,
            item.pronunciation.as_deref(),
            item.example.as_deref(),
            item.part_of_speech.as_deref(),
            item.memo.as_deref(),
            difficulty,
            created_at,
        ],
    )
    .map_err(|e| map_sqlite_err("upserting vocabulary entry", e))?;
    Ok(())
}

fn decode_vocabulary_row(row: &Row<'_>) -> rusqlite::Result<AtlasResult<VocabularyRecord>> {
    let id_raw: String = row.get(0)?;
    let deck_id_raw: String = row.get(1)?;
    let word: String = row.get(2)?;
    let meaning: String = row.get(3)?;
    let pronunciation: Option<String> = row.get(4)?;
    let example: Option<String> = row.get(5)?;
    let part_of_speech: Option<String> = row.get(6)?;
    let memo: Option<String> = row.get(7)?;
    let difficulty_raw: Option<i64> = row.get(8)?;
    let created_raw: String = row.get(9)?;

    Ok((|| {
        Ok(VocabularyRecord {
            id: parse_id(&id_raw, "vocabulary.id")?,
            deck_id: parse_id(&deck_id_raw, "vocabulary.deck_id")?,
            word,
            meaning,
            pronunciation,
            example,
            part_of_speech,
            memo,
            difficulty: parse_opt_difficulty(difficulty_raw, "vocabulary.difficulty")?,
            created_at: parse_timestamp(&created_raw, "vocabulary.created_at")?,
        })
    })())
}

fn insert_learning_record_with_conn(conn: &Connection, record: &LearningRecord) -> AtlasResult<()> {
    let mode = validate_study_mode(&record.mode)?;
    let reviewed_at = format_timestamp(&record.reviewed_at);

    conn.execute(
        "INSERT INTO learning_records (id, vocabulary_id, mode, is_correct, reviewed_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            record.id.to_string(),
            record.vocabulary_id.to_string(),
            mode,
            bool_to_sql(record.is_correct),
            reviewed_at,
        ],
    )
    .map_err(|e| map_sqlite_err("inserting learning record", e))?;
    Ok(())
}

fn decode_learning_record_row(row: &Row<'_>) -> rusqlite::Result<AtlasResult<LearningRecord>> {
    let id_raw: String = row.get(0)?;
    let vocab_id_raw: String = row.get(1)?;
    let mode: String = row.get(2)?;
    let is_correct_raw: i64 = row.get(3)?;
    let reviewed_raw: String = row.get(4)?;

    Ok((|| {
        let id: LearningRecordId = parse_id(&id_raw, "learning_records.id")?;
        let vocabulary_id: VocabularyId =
            parse_id(&vocab_id_raw, "learning_records.vocabulary_id")?;
        validate_study_mode(&mode).map_err(|e| {
            AtlasError::Storage(format!("corrupt study mode in learning_records.mode: {e}"))
        })?;
        Ok(LearningRecord {
            id,
            vocabulary_id,
            mode,
            is_correct: sql_to_bool(is_correct_raw, "learning_records.is_correct")?,
            reviewed_at: parse_timestamp(&reviewed_raw, "learning_records.reviewed_at")?,
        })
    })())
}

fn upsert_learning_schedule_with_conn(
    conn: &Connection,
    schedule: &LearningScheduleRecord,
) -> AtlasResult<()> {
    let status = validate_schedule_status(&schedule.status)?;
    let next_review_at = format_timestamp(&schedule.next_review_at);
    let updated_at = format_timestamp(&schedule.updated_at);

    conn.execute(
        "INSERT INTO learning_schedules (
             vocabulary_id, status, interval_days, streak, wrong_count, next_review_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(vocabulary_id) DO UPDATE SET
             status = excluded.status,
             interval_days = excluded.interval_days,
             streak = excluded.streak,
             wrong_count = excluded.wrong_count,
             next_review_at = excluded.next_review_at,
             updated_at = excluded.updated_at",
        params![
            schedule.vocabulary_id.to_string(),
            status,
            u32_to_i64(schedule.interval_days),
            u32_to_i64(schedule.streak),
            u32_to_i64(schedule.wrong_count),
            next_review_at,
            updated_at,
        ],
    )
    .map_err(|e| map_sqlite_err("upserting learning schedule", e))?;
    Ok(())
}

fn decode_learning_schedule_row(
    row: &Row<'_>,
) -> rusqlite::Result<AtlasResult<LearningScheduleRecord>> {
    let vocab_id_raw: String = row.get(0)?;
    let status: String = row.get(1)?;
    let interval_raw: i64 = row.get(2)?;
    let streak_raw: i64 = row.get(3)?;
    let wrong_raw: i64 = row.get(4)?;
    let next_review_raw: String = row.get(5)?;
    let updated_raw: String = row.get(6)?;

    Ok((|| {
        validate_schedule_status(&status).map_err(|e| {
            AtlasError::Storage(format!(
                "corrupt schedule status in learning_schedules.status: {e}"
            ))
        })?;
        Ok(LearningScheduleRecord {
            vocabulary_id: parse_id(&vocab_id_raw, "learning_schedules.vocabulary_id")?,
            status,
            interval_days: i64_to_u32(interval_raw, "learning_schedules.interval_days")?,
            streak: i64_to_u32(streak_raw, "learning_schedules.streak")?,
            wrong_count: i64_to_u32(wrong_raw, "learning_schedules.wrong_count")?,
            next_review_at: parse_timestamp(&next_review_raw, "learning_schedules.next_review_at")?,
            updated_at: parse_timestamp(&updated_raw, "learning_schedules.updated_at")?,
        })
    })())
}

// ---------------------------------------------------------------------------
// SqliteStorage implementations
// ---------------------------------------------------------------------------

#[async_trait]
impl SoundStore for SqliteStorage {
    async fn upsert_sound(&self, sound: &SoundRecord) -> AtlasResult<()> {
        let sound = sound.clone();
        self.with_connection_async(move |conn| upsert_sound_with_conn(conn, &sound))
            .await
    }

    async fn upsert_sounds_batch(&self, sounds: &[SoundRecord]) -> AtlasResult<usize> {
        let sounds = sounds.to_vec();
        self.with_transaction_async(move |tx| {
            for sound in &sounds {
                upsert_sound_with_conn(tx, sound)?;
            }
            Ok(sounds.len())
        })
        .await
    }

    async fn get_sound(&self, id: SoundId) -> AtlasResult<Option<SoundRecord>> {
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, file_path, is_copied_to_library, size_bytes, duration_ms,
                            category, description, is_favorite, shortcut, registered_at
                     FROM sounds
                     WHERE id = ?1",
                )
                .map_err(|e| map_sqlite_err("preparing get_sound query", e))?;

            let row = stmt
                .query_row(params![id.to_string()], decode_sound_row)
                .optional()
                .map_err(|e| map_sqlite_err("querying sound by id", e))?;

            row.transpose()
        })
        .await
    }

    async fn list_sounds(
        &self,
        category: Option<&str>,
        favorites_only: bool,
    ) -> AtlasResult<Vec<SoundRecord>> {
        let category = category.map(str::to_owned);
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, file_path, is_copied_to_library, size_bytes, duration_ms,
                            category, description, is_favorite, shortcut, registered_at
                     FROM sounds
                     WHERE (?1 IS NULL OR category = ?1)
                       AND (?2 = 0 OR is_favorite = 1)
                     ORDER BY registered_at ASC, name ASC",
                )
                .map_err(|e| map_sqlite_err("preparing list_sounds query", e))?;

            let rows = stmt
                .query_map(
                    params![category.as_deref(), bool_to_sql(favorites_only)],
                    decode_sound_row,
                )
                .map_err(|e| map_sqlite_err("querying sounds list", e))?;

            let mut out = Vec::new();
            for row in rows {
                let decoded = row.map_err(|e| map_sqlite_err("reading sound row", e))??;
                out.push(decoded);
            }
            Ok(out)
        })
        .await
    }

    async fn find_sound_by_shortcut(&self, shortcut: &str) -> AtlasResult<Option<SoundRecord>> {
        let shortcut = validate_non_empty(shortcut, "shortcut")?.to_owned();
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, file_path, is_copied_to_library, size_bytes, duration_ms,
                            category, description, is_favorite, shortcut, registered_at
                     FROM sounds
                     WHERE shortcut = ?1",
                )
                .map_err(|e| map_sqlite_err("preparing find_sound_by_shortcut query", e))?;

            let row = stmt
                .query_row(params![shortcut], decode_sound_row)
                .optional()
                .map_err(|e| map_sqlite_err("querying sound by shortcut", e))?;

            row.transpose()
        })
        .await
    }

    async fn set_sound_favorite(&self, id: SoundId, is_favorite: bool) -> AtlasResult<()> {
        self.with_connection_async(move |conn| {
            let affected = conn
                .execute(
                    "UPDATE sounds SET is_favorite = ?1 WHERE id = ?2",
                    params![bool_to_sql(is_favorite), id.to_string()],
                )
                .map_err(|e| map_sqlite_err("updating sound favorite flag", e))?;

            if affected == 0 {
                return Err(AtlasError::NotFound {
                    entity: "Sound".to_owned(),
                    id: id.to_string(),
                });
            }
            Ok(())
        })
        .await
    }

    async fn delete_sound(&self, id: SoundId) -> AtlasResult<bool> {
        self.with_connection_async(move |conn| {
            let affected = conn
                .execute("DELETE FROM sounds WHERE id = ?1", params![id.to_string()])
                .map_err(|e| map_sqlite_err("deleting sound record", e))?;
            Ok(affected > 0)
        })
        .await
    }
}

#[async_trait]
impl VocabularyStore for SqliteStorage {
    async fn upsert_deck(&self, deck: &VocabularyDeckRecord) -> AtlasResult<()> {
        let deck = deck.clone();
        self.with_connection_async(move |conn| upsert_deck_with_conn(conn, &deck))
            .await
    }

    async fn get_deck(&self, id: VocabularyDeckId) -> AtlasResult<Option<VocabularyDeckRecord>> {
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, description, created_at
                     FROM vocabulary_decks
                     WHERE id = ?1",
                )
                .map_err(|e| map_sqlite_err("preparing get_deck query", e))?;

            let row = stmt
                .query_row(params![id.to_string()], decode_deck_row)
                .optional()
                .map_err(|e| map_sqlite_err("querying vocabulary deck by id", e))?;

            row.transpose()
        })
        .await
    }

    async fn list_decks(&self) -> AtlasResult<Vec<VocabularyDeckRecord>> {
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, description, created_at
                     FROM vocabulary_decks
                     ORDER BY created_at ASC, name ASC",
                )
                .map_err(|e| map_sqlite_err("preparing list_decks query", e))?;

            let rows = stmt
                .query_map([], decode_deck_row)
                .map_err(|e| map_sqlite_err("querying vocabulary decks", e))?;

            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| map_sqlite_err("reading deck row", e))??);
            }
            Ok(out)
        })
        .await
    }

    async fn delete_deck(&self, id: VocabularyDeckId) -> AtlasResult<bool> {
        self.with_connection_async(move |conn| {
            let affected = conn
                .execute(
                    "DELETE FROM vocabulary_decks WHERE id = ?1",
                    params![id.to_string()],
                )
                .map_err(|e| map_sqlite_err("deleting vocabulary deck", e))?;
            Ok(affected > 0)
        })
        .await
    }

    async fn upsert_vocabulary(&self, item: &VocabularyRecord) -> AtlasResult<()> {
        let item = item.clone();
        self.with_connection_async(move |conn| upsert_vocabulary_with_conn(conn, &item))
            .await
    }

    async fn upsert_vocabulary_batch(&self, items: &[VocabularyRecord]) -> AtlasResult<usize> {
        let items = items.to_vec();
        self.with_transaction_async(move |tx| {
            for item in &items {
                upsert_vocabulary_with_conn(tx, item)?;
            }
            Ok(items.len())
        })
        .await
    }

    async fn get_vocabulary(&self, id: VocabularyId) -> AtlasResult<Option<VocabularyRecord>> {
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, deck_id, word, meaning, pronunciation, example,
                            part_of_speech, memo, difficulty, created_at
                     FROM vocabulary
                     WHERE id = ?1",
                )
                .map_err(|e| map_sqlite_err("preparing get_vocabulary query", e))?;

            let row = stmt
                .query_row(params![id.to_string()], decode_vocabulary_row)
                .optional()
                .map_err(|e| map_sqlite_err("querying vocabulary entry by id", e))?;

            row.transpose()
        })
        .await
    }

    async fn list_vocabulary_by_deck(
        &self,
        deck_id: VocabularyDeckId,
    ) -> AtlasResult<Vec<VocabularyRecord>> {
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, deck_id, word, meaning, pronunciation, example,
                            part_of_speech, memo, difficulty, created_at
                     FROM vocabulary
                     WHERE deck_id = ?1
                     ORDER BY created_at ASC, word ASC",
                )
                .map_err(|e| map_sqlite_err("preparing list_vocabulary_by_deck query", e))?;

            let rows = stmt
                .query_map(params![deck_id.to_string()], decode_vocabulary_row)
                .map_err(|e| map_sqlite_err("querying vocabulary by deck", e))?;

            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| map_sqlite_err("reading vocabulary row", e))??);
            }
            Ok(out)
        })
        .await
    }

    async fn delete_vocabulary(&self, id: VocabularyId) -> AtlasResult<bool> {
        self.with_connection_async(move |conn| {
            let affected = conn
                .execute(
                    "DELETE FROM vocabulary WHERE id = ?1",
                    params![id.to_string()],
                )
                .map_err(|e| map_sqlite_err("deleting vocabulary entry", e))?;
            Ok(affected > 0)
        })
        .await
    }

    async fn insert_learning_record(&self, record: &LearningRecord) -> AtlasResult<()> {
        let record = record.clone();
        self.with_connection_async(move |conn| insert_learning_record_with_conn(conn, &record))
            .await
    }

    async fn list_learning_records(
        &self,
        vocabulary_id: VocabularyId,
    ) -> AtlasResult<Vec<LearningRecord>> {
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, vocabulary_id, mode, is_correct, reviewed_at
                     FROM learning_records
                     WHERE vocabulary_id = ?1
                     ORDER BY reviewed_at ASC, id ASC",
                )
                .map_err(|e| map_sqlite_err("preparing list_learning_records query", e))?;

            let rows = stmt
                .query_map(
                    params![vocabulary_id.to_string()],
                    decode_learning_record_row,
                )
                .map_err(|e| map_sqlite_err("querying learning records", e))?;

            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| map_sqlite_err("reading learning record row", e))??);
            }
            Ok(out)
        })
        .await
    }

    async fn list_wrong_vocabulary_ids(
        &self,
        deck_id: Option<VocabularyDeckId>,
    ) -> AtlasResult<Vec<VocabularyId>> {
        let deck_id_str = deck_id.map(|id| id.to_string());
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT lr.vocabulary_id
                     FROM learning_records lr
                     INNER JOIN vocabulary v ON v.id = lr.vocabulary_id
                     WHERE lr.is_correct = 0
                       AND (?1 IS NULL OR v.deck_id = ?1)
                     ORDER BY lr.vocabulary_id ASC",
                )
                .map_err(|e| map_sqlite_err("preparing list_wrong_vocabulary_ids query", e))?;

            let rows = stmt
                .query_map(params![deck_id_str.as_deref()], |row| {
                    let raw: String = row.get(0)?;
                    Ok(raw)
                })
                .map_err(|e| map_sqlite_err("querying wrong vocabulary ids", e))?;

            let mut out = Vec::new();
            for row in rows {
                let raw = row.map_err(|e| map_sqlite_err("reading wrong vocabulary id row", e))?;
                out.push(parse_id(&raw, "learning_records.vocabulary_id")?);
            }
            Ok(out)
        })
        .await
    }

    async fn upsert_learning_schedule(&self, schedule: &LearningScheduleRecord) -> AtlasResult<()> {
        let schedule = schedule.clone();
        self.with_connection_async(move |conn| upsert_learning_schedule_with_conn(conn, &schedule))
            .await
    }

    async fn get_learning_schedule(
        &self,
        vocabulary_id: VocabularyId,
    ) -> AtlasResult<Option<LearningScheduleRecord>> {
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT vocabulary_id, status, interval_days, streak, wrong_count,
                            next_review_at, updated_at
                     FROM learning_schedules
                     WHERE vocabulary_id = ?1",
                )
                .map_err(|e| map_sqlite_err("preparing get_learning_schedule query", e))?;

            let row = stmt
                .query_row(
                    params![vocabulary_id.to_string()],
                    decode_learning_schedule_row,
                )
                .optional()
                .map_err(|e| map_sqlite_err("querying learning schedule", e))?;

            row.transpose()
        })
        .await
    }

    async fn list_due_schedules(
        &self,
        as_of: DateTime<Utc>,
        limit: Option<usize>,
    ) -> AtlasResult<Vec<LearningScheduleRecord>> {
        let as_of_str = format_timestamp(&as_of);
        let limit_i64 = match limit {
            None => -1_i64,
            Some(n) => i64::try_from(n).map_err(|_| {
                AtlasError::Validation(format!("limit ({n}) exceeds SQLite i64 maximum"))
            })?,
        };
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT vocabulary_id, status, interval_days, streak, wrong_count,
                            next_review_at, updated_at
                     FROM learning_schedules
                     WHERE next_review_at <= ?1
                     ORDER BY next_review_at ASC, vocabulary_id ASC
                     LIMIT ?2",
                )
                .map_err(|e| map_sqlite_err("preparing list_due_schedules query", e))?;

            let rows = stmt
                .query_map(params![as_of_str, limit_i64], decode_learning_schedule_row)
                .map_err(|e| map_sqlite_err("querying due learning schedules", e))?;

            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| map_sqlite_err("reading learning schedule row", e))??);
            }
            Ok(out)
        })
        .await
    }

    async fn record_review_with_schedule(
        &self,
        record: &LearningRecord,
        schedule: &LearningScheduleRecord,
    ) -> AtlasResult<()> {
        if record.vocabulary_id != schedule.vocabulary_id {
            return Err(AtlasError::Validation(
                "learning record and schedule must reference the same vocabulary_id".to_owned(),
            ));
        }
        let record = record.clone();
        let schedule = schedule.clone();
        self.with_transaction_async(move |tx| {
            insert_learning_record_with_conn(tx, &record)?;
            upsert_learning_schedule_with_conn(tx, &schedule)?;
            Ok(())
        })
        .await
    }
}
