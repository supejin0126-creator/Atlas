//! Spaced Repetition System (SRS), quiz engine across all 5 study modes,
//! wrong-answer tracking, and learning statistics (spec.md 12.5, 12.6, 12.7, 18.5).

use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, Utc};

use atlas_core::{
    AtlasError, AtlasEvent, AtlasResult, EventBus, LearningRecordId, ModuleId, VocabularyDeckId,
    VocabularyId,
};
use atlas_storage::{LearningRecord, LearningScheduleRecord, SqliteStorage, VocabularyStore};

use crate::library::record_to_entry;
use crate::{
    DailyLearningStats, LearningStatus, QuizEngine, QuizGrade, QuizQuestion, QuizSubmission,
    SpacedRepetitionEngine, SrsSchedule, StudyMode, VocabularyEntry,
};

/// Maximum interval in days assigned by [`SimpleSrsEngine`].
pub const MAX_SRS_INTERVAL_DAYS: u32 = 180;

/// Verifiable, deterministic Spaced Repetition System engine (spec.md 12.6).
///
/// State transitions:
/// - Correct: `New -> Learning (1d) -> DueForReview (3d -> 7d -> 14d) -> Mastered (30d..=180d)`
/// - Incorrect: resets `streak = 0`, increments `wrong_count`, sets `Learning` with short 4-hour retry.
#[derive(Debug, Clone, Copy, Default)]
pub struct SimpleSrsEngine;

impl SimpleSrsEngine {
    /// Creates a new [`SimpleSrsEngine`].
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Creates an initial `New` schedule for a freshly registered vocabulary item.
    #[must_use]
    pub fn initial_schedule(vocabulary_id: VocabularyId, now: DateTime<Utc>) -> SrsSchedule {
        SrsSchedule {
            vocabulary_id,
            status: LearningStatus::New,
            interval_days: 0,
            streak: 0,
            wrong_count: 0,
            next_review_at: now,
        }
    }
}

impl SpacedRepetitionEngine for SimpleSrsEngine {
    fn compute_next(
        &self,
        current: &SrsSchedule,
        is_correct: bool,
        now: DateTime<Utc>,
    ) -> SrsSchedule {
        if is_correct {
            let next_streak = current.streak.saturating_add(1);
            let (status, interval_days) = match next_streak {
                1 => (LearningStatus::Learning, 1),
                2 => (LearningStatus::DueForReview, 3),
                3 => (LearningStatus::DueForReview, 7),
                4 => (LearningStatus::DueForReview, 14),
                _ => {
                    let doubled = current
                        .interval_days
                        .max(15)
                        .saturating_mul(2)
                        .min(MAX_SRS_INTERVAL_DAYS);
                    (LearningStatus::Mastered, doubled)
                }
            };
            SrsSchedule {
                vocabulary_id: current.vocabulary_id,
                status,
                interval_days,
                streak: next_streak,
                wrong_count: current.wrong_count,
                next_review_at: now + Duration::days(i64::from(interval_days)),
            }
        } else {
            SrsSchedule {
                vocabulary_id: current.vocabulary_id,
                status: LearningStatus::Learning,
                interval_days: 1,
                streak: 0,
                wrong_count: current.wrong_count.saturating_add(1),
                next_review_at: now + Duration::hours(4),
            }
        }
    }
}

/// Local vocabulary quiz, SRS review, and statistics engine backed by [`SqliteStorage`].
#[derive(Clone)]
pub struct LocalLearningEngine {
    storage: SqliteStorage,
    srs: Arc<dyn SpacedRepetitionEngine>,
    events: Option<EventBus>,
    write_lock: Arc<tokio::sync::Mutex<()>>,
}

impl fmt::Debug for LocalLearningEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalLearningEngine")
            .field("has_events", &self.events.is_some())
            .finish()
    }
}

impl LocalLearningEngine {
    /// Creates a learning engine backed by `storage` with [`SimpleSrsEngine`].
    #[must_use]
    pub fn new(storage: SqliteStorage) -> Self {
        Self {
            storage,
            srs: Arc::new(SimpleSrsEngine::new()),
            events: None,
            write_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Replaces the spaced repetition algorithm with a custom [`SpacedRepetitionEngine`].
    #[must_use]
    pub fn with_srs(mut self, srs: Arc<dyn SpacedRepetitionEngine>) -> Self {
        self.srs = srs;
        self
    }

    /// Attaches an [`EventBus`] to publish [`AtlasEvent::VocabularyReviewed`] events.
    #[must_use]
    pub fn with_events(mut self, events: EventBus) -> Self {
        self.events = Some(events);
        self
    }

    /// Records a flashcard memorization outcome (`memorized: true/false`) atomically with SRS update.
    pub async fn record_flashcard_outcome(
        &self,
        vocabulary_id: VocabularyId,
        memorized: bool,
    ) -> AtlasResult<SrsSchedule> {
        self.record_outcome_at(vocabulary_id, StudyMode::Flashcard, memorized, Utc::now())
            .await
    }

    /// Records a review outcome at an explicit timestamp `now` (useful for deterministic SRS tests).
    pub async fn record_outcome_at(
        &self,
        vocabulary_id: VocabularyId,
        mode: StudyMode,
        is_correct: bool,
        now: DateTime<Utc>,
    ) -> AtlasResult<SrsSchedule> {
        let next = {
            let _guard = self.write_lock.lock().await;

            if self.storage.get_vocabulary(vocabulary_id).await?.is_none() {
                return Err(AtlasError::NotFound {
                    entity: "Vocabulary".to_owned(),
                    id: vocabulary_id.to_string(),
                });
            }

            let current = match self.storage.get_learning_schedule(vocabulary_id).await? {
                Some(rec) => record_to_schedule(rec)?,
                None => SimpleSrsEngine::initial_schedule(vocabulary_id, now),
            };
            let next = self.srs.compute_next(&current, is_correct, now);

            let record = LearningRecord {
                id: LearningRecordId::new(),
                vocabulary_id,
                mode: study_mode_to_storage_slug(mode).to_owned(),
                is_correct,
                reviewed_at: now,
            };
            let schedule_rec = schedule_to_record(&next, now);

            self.storage
                .record_review_with_schedule(&record, &schedule_rec)
                .await?;

            next
        };

        if let Some(bus) = &self.events {
            bus.publish(
                ModuleId::Vocabulary,
                AtlasEvent::VocabularyReviewed {
                    vocabulary_id,
                    correct: is_correct,
                },
            );
        }

        Ok(next)
    }

    /// Retrieves the persisted [`SrsSchedule`] for a vocabulary entry.
    pub async fn get_schedule(
        &self,
        vocabulary_id: VocabularyId,
    ) -> AtlasResult<Option<SrsSchedule>> {
        self.storage
            .get_learning_schedule(vocabulary_id)
            .await?
            .map(record_to_schedule)
            .transpose()
    }

    /// Lists vocabulary entries whose review is due on or before `as_of`.
    pub async fn due_words(
        &self,
        deck_id: Option<VocabularyDeckId>,
        as_of: DateTime<Utc>,
    ) -> AtlasResult<Vec<VocabularyEntry>> {
        let schedules = self.storage.list_due_schedules(as_of, None).await?;
        let mut out = Vec::with_capacity(schedules.len());
        for sched in schedules {
            if let Some(rec) = self.storage.get_vocabulary(sched.vocabulary_id).await? {
                if deck_id.is_none_or(|did| rec.deck_id == did) {
                    out.push(record_to_entry(rec));
                }
            }
        }
        Ok(out)
    }

    /// Lists distinct vocabulary entries that have at least one wrong-answer record (spec.md 12.5).
    pub async fn wrong_words(
        &self,
        deck_id: Option<VocabularyDeckId>,
    ) -> AtlasResult<Vec<VocabularyEntry>> {
        let ids = self.storage.list_wrong_vocabulary_ids(deck_id).await?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(rec) = self.storage.get_vocabulary(id).await? {
                out.push(record_to_entry(rec));
            }
        }
        Ok(out)
    }

    /// Computes daily learning statistics and consecutive daily study streak (spec.md 12.7).
    pub async fn daily_stats(&self, date: NaiveDate) -> AtlasResult<DailyLearningStats> {
        let decks = self.storage.list_decks().await?;
        let mut studied_word_ids: HashSet<VocabularyId> = HashSet::new();
        let mut correct_count: u64 = 0;
        let mut wrong_count: u64 = 0;
        let mut active_dates: BTreeSet<NaiveDate> = BTreeSet::new();

        for deck in decks {
            let words = self.storage.list_vocabulary_by_deck(deck.id).await?;
            for word in words {
                let records = self.storage.list_learning_records(word.id).await?;
                for rec in records {
                    let rec_date = rec.reviewed_at.date_naive();
                    active_dates.insert(rec_date);
                    if rec_date == date {
                        studied_word_ids.insert(rec.vocabulary_id);
                        if rec.is_correct {
                            correct_count += 1;
                        } else {
                            wrong_count += 1;
                        }
                    }
                }
            }
        }

        let total_attempts = correct_count + wrong_count;
        let accuracy_rate = if total_attempts == 0 {
            0.0
        } else {
            (correct_count as f64 / total_attempts as f64) as f32
        };

        let due_review_count = self
            .storage
            .list_due_schedules(Utc::now(), None)
            .await?
            .len() as u64;

        // Compute consecutive daily study streak ending on `date`.
        let mut consecutive_days: u32 = 0;
        let mut cursor = date;
        while active_dates.contains(&cursor) {
            consecutive_days = consecutive_days.saturating_add(1);
            match cursor.pred_opt() {
                Some(prev) => cursor = prev,
                None => break,
            }
        }

        Ok(DailyLearningStats {
            date,
            words_studied: studied_word_ids.len() as u64,
            correct_count,
            wrong_count,
            accuracy_rate,
            due_review_count,
            consecutive_days,
        })
    }
}

#[async_trait]
impl QuizEngine for LocalLearningEngine {
    async fn build_session(
        &self,
        deck_id: VocabularyDeckId,
        mode: StudyMode,
        count: usize,
    ) -> AtlasResult<Vec<QuizQuestion>> {
        if count == 0 {
            return Err(AtlasError::Validation(
                "quiz session count must be >= 1".to_owned(),
            ));
        }

        let deck_words: Vec<VocabularyEntry> = self
            .storage
            .list_vocabulary_by_deck(deck_id)
            .await?
            .into_iter()
            .map(record_to_entry)
            .collect();

        if deck_words.is_empty() {
            return Ok(Vec::new());
        }

        let mut pool: Vec<VocabularyEntry> = match mode {
            StudyMode::WrongAnswerReview => {
                let wrong_ids: HashSet<VocabularyId> = self
                    .storage
                    .list_wrong_vocabulary_ids(Some(deck_id))
                    .await?
                    .into_iter()
                    .collect();
                deck_words
                    .iter()
                    .filter(|w| wrong_ids.contains(&w.id))
                    .cloned()
                    .collect()
            }
            _ => deck_words.clone(),
        };

        if mode == StudyMode::Random {
            let seed = Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64;
            deterministic_shuffle(&mut pool, seed);
        }

        let selected = pool.into_iter().take(count);
        let mut questions = Vec::new();

        for item in selected {
            let choices = if mode == StudyMode::MultipleChoice {
                build_multiple_choice_options(&item, &deck_words)
            } else {
                Vec::new()
            };
            questions.push(QuizQuestion {
                vocabulary_id: item.id,
                mode,
                prompt_word: item.word,
                choices,
            });
        }

        Ok(questions)
    }

    async fn grade(&self, submission: &QuizSubmission) -> AtlasResult<QuizGrade> {
        let entry = self
            .storage
            .get_vocabulary(submission.vocabulary_id)
            .await?
            .ok_or_else(|| AtlasError::NotFound {
                entity: "Vocabulary".to_owned(),
                id: submission.vocabulary_id.to_string(),
            })?;

        let is_correct = match submission.mode {
            StudyMode::Subjective => is_subjective_match(&submission.user_answer, &entry.meaning),
            _ => normalize_answer(&submission.user_answer) == normalize_answer(&entry.meaning),
        };

        self.record_outcome_at(
            submission.vocabulary_id,
            submission.mode,
            is_correct,
            Utc::now(),
        )
        .await?;

        Ok(QuizGrade {
            vocabulary_id: submission.vocabulary_id,
            is_correct,
            expected_meaning: entry.meaning,
        })
    }
}

/// Maps [`StudyMode`] to the exact SQLite `learning_records.mode` CHECK slug in `atlas-storage`.
#[must_use]
pub const fn study_mode_to_storage_slug(mode: StudyMode) -> &'static str {
    match mode {
        StudyMode::Flashcard => "flashcard",
        StudyMode::MultipleChoice => "multiple_choice",
        StudyMode::Subjective => "subjective",
        StudyMode::Random => "random",
        StudyMode::WrongAnswerReview => "wrong_review",
    }
}

/// Maps [`LearningStatus`] to the exact SQLite `learning_schedules.status` CHECK slug.
#[must_use]
pub const fn learning_status_to_storage_slug(status: LearningStatus) -> &'static str {
    match status {
        LearningStatus::New => "new",
        LearningStatus::Learning => "learning",
        LearningStatus::DueForReview => "due_for_review",
        LearningStatus::Mastered => "mastered",
    }
}

/// Parses a SQLite `learning_schedules.status` slug back into [`LearningStatus`].
pub fn storage_slug_to_learning_status(slug: &str) -> AtlasResult<LearningStatus> {
    match slug {
        "new" => Ok(LearningStatus::New),
        "learning" => Ok(LearningStatus::Learning),
        "due_for_review" => Ok(LearningStatus::DueForReview),
        "mastered" => Ok(LearningStatus::Mastered),
        other => Err(AtlasError::Storage(format!(
            "corrupt learning schedule status '{other}' in storage"
        ))),
    }
}

fn schedule_to_record(sched: &SrsSchedule, now: DateTime<Utc>) -> LearningScheduleRecord {
    LearningScheduleRecord {
        vocabulary_id: sched.vocabulary_id,
        status: learning_status_to_storage_slug(sched.status).to_owned(),
        interval_days: sched.interval_days,
        streak: sched.streak,
        wrong_count: sched.wrong_count,
        next_review_at: sched.next_review_at,
        updated_at: now,
    }
}

fn record_to_schedule(rec: LearningScheduleRecord) -> AtlasResult<SrsSchedule> {
    Ok(SrsSchedule {
        vocabulary_id: rec.vocabulary_id,
        status: storage_slug_to_learning_status(&rec.status)?,
        interval_days: rec.interval_days,
        streak: rec.streak,
        wrong_count: rec.wrong_count,
        next_review_at: rec.next_review_at,
    })
}

fn normalize_answer(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn is_subjective_match(user_answer: &str, expected_meaning: &str) -> bool {
    let norm_user = normalize_answer(user_answer);
    if norm_user.is_empty() {
        return false;
    }
    if norm_user == normalize_answer(expected_meaning) {
        return true;
    }
    // Accept exact match against any comma/semicolon-separated meaning variant.
    expected_meaning
        .split([',', ';', '/'])
        .map(normalize_answer)
        .any(|part| !part.is_empty() && part == norm_user)
}

fn build_multiple_choice_options(
    target: &VocabularyEntry,
    deck_words: &[VocabularyEntry],
) -> Vec<String> {
    let mut options = vec![target.meaning.clone()];
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(normalize_answer(&target.meaning));

    let mut distractors: Vec<String> = deck_words
        .iter()
        .filter(|w| w.id != target.id)
        .filter_map(|w| {
            let norm = normalize_answer(&w.meaning);
            seen.insert(norm).then(|| w.meaning.clone())
        })
        .collect();

    let seed = target.id.as_uuid().as_u128() as u64;
    deterministic_shuffle(&mut distractors, seed);
    options.extend(distractors.into_iter().take(3));
    deterministic_shuffle(&mut options, seed.wrapping_add(0x9e37_79b9_7f4a_7c15));
    options
}

fn deterministic_shuffle<T>(slice: &mut [T], mut state: u64) {
    if slice.len() <= 1 {
        return;
    }
    if state == 0 {
        state = 0x517c_c1b7_2722_0a95;
    }
    for i in (1..slice.len()).rev() {
        // SplitMix64 step — deterministic, fast, zero external RNG crate needed.
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        let j = (z as usize) % (i + 1);
        slice.swap(i, j);
    }
}

#[cfg(test)]
mod tests {
    use atlas_storage::StorageBackend;

    use super::*;
    use crate::{SqliteVocabularyLibrary, VocabularyLibrary};

    #[tokio::test]
    async fn concurrent_reviews_do_not_lose_streak_or_wrong_count_updates() {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = SqliteStorage::open(dir.path().join("vocab.db")).expect("open");
        storage.initialize().await.expect("init");
        let library = SqliteVocabularyLibrary::new(storage.clone());
        let engine = LocalLearningEngine::new(storage.clone());

        let deck = library
            .create_deck("Concurrent".to_owned(), None)
            .await
            .expect("deck");
        let word_id = VocabularyId::new();
        library
            .add_word(&VocabularyEntry {
                id: word_id,
                deck_id: deck.id,
                word: "concurrent".to_owned(),
                meaning: "동시의".to_owned(),
                pronunciation: None,
                example: None,
                part_of_speech: None,
                memo: None,
                difficulty: None,
                created_at: Utc::now(),
            })
            .await
            .expect("add_word");

        let base_time = Utc::now();

        // Fire 16 parallel correct reviews and assert exact streak == 16.
        let mut handles = Vec::new();
        for i in 0..16_u32 {
            let eng = engine.clone();
            let t = base_time + Duration::seconds(i64::from(i));
            handles.push(tokio::spawn(async move {
                eng.record_outcome_at(word_id, StudyMode::Flashcard, true, t)
                    .await
            }));
        }
        for h in handles {
            h.await.expect("join").expect("record correct");
        }

        let sched_after_correct = engine
            .get_schedule(word_id)
            .await
            .expect("get_schedule")
            .expect("schedule exists");
        assert_eq!(sched_after_correct.streak, 16);
        assert_eq!(sched_after_correct.wrong_count, 0);
        assert_eq!(sched_after_correct.status, LearningStatus::Mastered);

        // Fire 10 parallel incorrect reviews and assert exact wrong_count == 10, streak == 0.
        let mut wrong_handles = Vec::new();
        for i in 0..10_u32 {
            let eng = engine.clone();
            let t = base_time + Duration::seconds(100 + i64::from(i));
            wrong_handles.push(tokio::spawn(async move {
                eng.record_outcome_at(word_id, StudyMode::WrongAnswerReview, false, t)
                    .await
            }));
        }
        for h in wrong_handles {
            h.await.expect("join").expect("record wrong");
        }

        let sched_after_wrong = engine
            .get_schedule(word_id)
            .await
            .expect("get_schedule")
            .expect("schedule exists");
        assert_eq!(sched_after_wrong.streak, 0);
        assert_eq!(sched_after_wrong.wrong_count, 10);
        assert_eq!(sched_after_wrong.status, LearningStatus::Learning);

        let records = storage
            .list_learning_records(word_id)
            .await
            .expect("list records");
        assert_eq!(records.len(), 26);
    }
}
