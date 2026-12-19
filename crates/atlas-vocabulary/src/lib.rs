//! Atlas Vocabulary — local English vocabulary decks, quiz modes, spaced repetition
//! (SRS), CSV import/export, and offline pronunciation contracts (spec.md Section 12).

use std::path::Path;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use atlas_core::{
    AtlasError, AtlasResult, ConsentToken, Module, ModuleContext, ModuleDescriptor, ModuleHealth,
    ModuleId, VocabularyDeckId, VocabularyId,
};

pub mod csv_io;
pub mod learning;
pub mod library;
pub mod pronunciation;

pub use csv_io::{
    export_vocabulary_backup, format_csv_row, import_vocabulary_backup,
    parse_bulk_vocabulary_lines, parse_csv_records, parse_vocabulary_csv, VocabularyBackupManifest,
    VocabularyRestoreReport, CSV_HEADER, VOCABULARY_BACKUP_VERSION,
};
pub use learning::{
    learning_status_to_storage_slug, storage_slug_to_learning_status, study_mode_to_storage_slug,
    LocalLearningEngine, SimpleSrsEngine, MAX_SRS_INTERVAL_DAYS,
};
pub use library::{
    difficulty_to_u8, pos_to_slug, slug_to_pos, u8_to_difficulty, SqliteVocabularyLibrary,
    DELETE_DECK_CONSENT_ACTION, DELETE_WORD_CONSENT_ACTION,
};
pub use pronunciation::LocalPronunciationService;

/// Optional grammatical part of speech (spec.md 12.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartOfSpeech {
    /// Noun.
    Noun,
    /// Verb.
    Verb,
    /// Adjective.
    Adjective,
    /// Adverb.
    Adverb,
    /// Preposition.
    Preposition,
    /// Conjunction.
    Conjunction,
    /// Phrase or idiom.
    Phrase,
    /// Other category.
    Other,
}

/// Optional user-assigned difficulty level (spec.md 12.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DifficultyLevel {
    /// Beginner / easy.
    Easy,
    /// Intermediate.
    Medium,
    /// Advanced / hard.
    Hard,
}

/// Spaced repetition mastery states (spec.md 12.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LearningStatus {
    /// Newly added word not yet studied.
    New,
    /// Actively being learned.
    Learning,
    /// Scheduled for upcoming review.
    DueForReview,
    /// Consistently recalled across intervals.
    Mastered,
}

/// Supported vocabulary study modes (spec.md 12.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StudyMode {
    /// Basic flashcard memorization mode.
    Flashcard,
    /// Multiple-choice meaning selection mode.
    MultipleChoice,
    /// Subjective free-text meaning entry mode.
    Subjective,
    /// Randomized deck study mode.
    Random,
    /// Dedicated wrong-answer review mode.
    WrongAnswerReview,
}

/// Offline pronunciation source (spec.md 12.8 — external online speech APIs are forbidden as required deps).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PronunciationSource {
    /// Bundled or user-provided local audio file.
    LocalAsset,
    /// Operating system offline speech synthesis (Windows SAPI, Linux speech-dispatcher, Android TTS).
    OfflinePlatformTts,
}

/// User-created vocabulary deck (spec.md 12.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabularyDeck {
    /// Unique deck ID.
    pub id: VocabularyDeckId,
    /// Deck title.
    pub name: String,
    /// Optional deck description.
    pub description: Option<String>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
}

/// Vocabulary entry with required `word` & `meaning` and optional metadata (spec.md 12.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabularyEntry {
    /// Unique entry ID.
    pub id: VocabularyId,
    /// Owning deck ID.
    pub deck_id: VocabularyDeckId,
    /// English word (required).
    pub word: String,
    /// Korean meaning (required).
    pub meaning: String,
    /// Optional phonetic pronunciation notation.
    pub pronunciation: Option<String>,
    /// Optional example sentence.
    pub example: Option<String>,
    /// Optional part of speech.
    pub part_of_speech: Option<PartOfSpeech>,
    /// Optional personal user memo.
    pub memo: Option<String>,
    /// Optional user-assigned difficulty.
    pub difficulty: Option<DifficultyLevel>,
    /// Registration timestamp.
    pub created_at: DateTime<Utc>,
}

impl VocabularyEntry {
    /// Validates required fields (`word` and `meaning` must be non-empty, spec.md 12.2).
    pub fn validate(&self) -> AtlasResult<()> {
        if self.word.trim().is_empty() {
            return Err(AtlasError::Validation(
                "vocabulary word is required and must not be empty".to_owned(),
            ));
        }
        if self.meaning.trim().is_empty() {
            return Err(AtlasError::Validation(
                "vocabulary meaning is required and must not be empty".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Report returned by CSV or batch vocabulary imports (spec.md 12.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabularyImportReport {
    /// Number of words successfully imported.
    pub imported_count: u64,
    /// Duplicate words skipped or flagged.
    pub duplicate_words: Vec<String>,
    /// Row numbers (1-based) with invalid/incomplete data.
    pub invalid_rows: Vec<usize>,
}

/// Quiz question generated for a study session (spec.md 12.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuizQuestion {
    /// Target vocabulary entry ID.
    pub vocabulary_id: VocabularyId,
    /// Study mode.
    pub mode: StudyMode,
    /// English word prompt.
    pub prompt_word: String,
    /// Candidate meanings for [`StudyMode::MultipleChoice`]; empty for subjective/flashcard.
    pub choices: Vec<String>,
}

/// User answer submission for grading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuizSubmission {
    /// Target vocabulary entry ID.
    pub vocabulary_id: VocabularyId,
    /// Study mode used.
    pub mode: StudyMode,
    /// User's selected or typed meaning.
    pub user_answer: String,
}

/// Grading result returned by [`QuizEngine::grade`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuizGrade {
    /// Target vocabulary entry ID.
    pub vocabulary_id: VocabularyId,
    /// Whether the answer was graded correct.
    pub is_correct: bool,
    /// Canonical expected meaning.
    pub expected_meaning: String,
}

/// Spaced Repetition System schedule state for a word (spec.md 12.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SrsSchedule {
    /// Target vocabulary entry ID.
    pub vocabulary_id: VocabularyId,
    /// Mastery status.
    pub status: LearningStatus,
    /// Next review interval in days.
    pub interval_days: u32,
    /// Consecutive correct answers.
    pub streak: u32,
    /// Total wrong answers.
    pub wrong_count: u32,
    /// Timestamp of next due review.
    pub next_review_at: DateTime<Utc>,
}

/// Daily learning statistics summary (spec.md 12.7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyLearningStats {
    /// Local/UTC study date.
    pub date: NaiveDate,
    /// Words studied on this date.
    pub words_studied: u64,
    /// Correct answers count.
    pub correct_count: u64,
    /// Wrong answers count.
    pub wrong_count: u64,
    /// Accuracy rate in `0.0..=1.0`.
    pub accuracy_rate: f32,
    /// Words currently due for review.
    pub due_review_count: u64,
    /// Consecutive daily study streak.
    pub consecutive_days: u32,
}

/// Deck and vocabulary CRUD contract (spec.md 12.3 & 12.9).
#[async_trait]
pub trait VocabularyLibrary: Send + Sync {
    /// Creates a new vocabulary deck.
    async fn create_deck(
        &self,
        name: String,
        description: Option<String>,
    ) -> AtlasResult<VocabularyDeck>;

    /// Deletes a deck; requires explicit [`ConsentToken`] (spec.md 12.9).
    async fn delete_deck(
        &self,
        deck_id: VocabularyDeckId,
        consent: &ConsentToken,
    ) -> AtlasResult<()>;

    /// Adds a validated word to a deck.
    async fn add_word(&self, entry: &VocabularyEntry) -> AtlasResult<()>;

    /// Deletes a word; requires explicit [`ConsentToken`] (spec.md 12.9).
    async fn delete_word(&self, id: VocabularyId, consent: &ConsentToken) -> AtlasResult<()>;

    /// Searches words and meanings within a deck or globally.
    async fn search_words(
        &self,
        deck_id: Option<VocabularyDeckId>,
        query: &str,
    ) -> AtlasResult<Vec<VocabularyEntry>>;
}

/// Quiz generation and grading contract (spec.md 12.5).
#[async_trait]
pub trait QuizEngine: Send + Sync {
    /// Generates a set of questions for the requested [`StudyMode`].
    async fn build_session(
        &self,
        deck_id: VocabularyDeckId,
        mode: StudyMode,
        count: usize,
    ) -> AtlasResult<Vec<QuizQuestion>>;

    /// Grades a user submission and records the outcome.
    async fn grade(&self, submission: &QuizSubmission) -> AtlasResult<QuizGrade>;
}

/// Pluggable Spaced Repetition System scheduling contract (spec.md 12.6).
pub trait SpacedRepetitionEngine: Send + Sync {
    /// Computes the next [`SrsSchedule`] given the previous state and whether the answer was correct.
    fn compute_next(
        &self,
        current: &SrsSchedule,
        is_correct: bool,
        now: DateTime<Utc>,
    ) -> SrsSchedule;
}

/// CSV import/export contract detecting duplicates and invalid rows (spec.md 12.4 & 12.9).
#[async_trait]
pub trait VocabularyCsvCodec: Send + Sync {
    /// Imports vocabulary rows from a local CSV file into `deck_id`.
    async fn import_csv(
        &self,
        deck_id: VocabularyDeckId,
        csv_path: &Path,
    ) -> AtlasResult<VocabularyImportReport>;

    /// Exports a deck to a local CSV file.
    async fn export_csv(&self, deck_id: VocabularyDeckId, csv_path: &Path) -> AtlasResult<u64>;
}

/// Strictly offline pronunciation provider contract (spec.md 12.8).
#[async_trait]
pub trait OfflinePronunciationProvider: Send + Sync {
    /// Reports which offline pronunciation backend is active.
    fn source(&self) -> PronunciationSource;

    /// Speaks or plays the pronunciation of `word` offline without external network calls.
    async fn pronounce_offline(&self, word: &str) -> AtlasResult<()>;
}

/// Atlas Vocabulary module implementation registered with [`atlas_core::ModuleRegistry`].
#[derive(Debug, Default)]
pub struct VocabularyModule {
    running: bool,
}

impl VocabularyModule {
    /// Creates a new uninitialized [`VocabularyModule`].
    #[must_use]
    pub const fn new() -> Self {
        Self { running: false }
    }
}

#[async_trait]
impl Module for VocabularyModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: ModuleId::Vocabulary,
            name: "Atlas Vocabulary",
            version: env!("CARGO_PKG_VERSION"),
            description: "Local English vocabulary decks, quizzes, spaced repetition, and offline pronunciation",
        }
    }

    async fn init(&mut self, _ctx: ModuleContext) -> AtlasResult<()> {
        self.running = true;
        tracing::info!("atlas-vocabulary module initialized");
        Ok(())
    }

    async fn shutdown(&mut self) -> AtlasResult<()> {
        self.running = false;
        Ok(())
    }

    fn health_check(&self) -> ModuleHealth {
        if self.running {
            ModuleHealth::Running
        } else {
            ModuleHealth::Stopped
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atlas_core::{AppConfig, AppState};

    use super::*;

    #[test]
    fn vocabulary_entry_requires_word_and_meaning_only() {
        let valid = VocabularyEntry {
            id: VocabularyId::new(),
            deck_id: VocabularyDeckId::new(),
            word: "ephemeral".to_owned(),
            meaning: "일시적인".to_owned(),
            pronunciation: None,
            example: None,
            part_of_speech: None,
            memo: None,
            difficulty: None,
            created_at: Utc::now(),
        };
        assert!(valid.validate().is_ok());

        let missing_word = VocabularyEntry {
            word: "   ".to_owned(),
            ..valid.clone()
        };
        assert!(missing_word.validate().is_err());

        let missing_meaning = VocabularyEntry {
            meaning: String::new(),
            ..valid
        };
        assert!(missing_meaning.validate().is_err());
    }

    #[tokio::test]
    async fn vocabulary_module_lifecycle() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(AppConfig::for_data_dir(dir.path())).expect("state");
        state
            .register_module(Box::new(VocabularyModule::new()))
            .await
            .expect("register");
        let results = state.start().await.expect("start");
        assert!(results[0].1.is_ok());
        assert_eq!(
            state.module_status(&ModuleId::Vocabulary).await,
            Some(ModuleHealth::Running)
        );
        state.shutdown(Duration::from_secs(1)).await.expect("stop");
        assert_eq!(
            state.module_status(&ModuleId::Vocabulary).await,
            Some(ModuleHealth::Stopped)
        );
    }
}
