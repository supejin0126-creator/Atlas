//! Phase 7 integration tests for `atlas-vocabulary` (spec.md Sections 12.2-12.9 & 19.2).
//!
//! Covers:
//! - Deck CRUD, rename, explicit `ConsentToken` deletion, and import from existing deck
//! - Word registration via direct add, bulk lines, CSV import (duplicates + invalid rows), and deck copy
//! - English word + Korean meaning search
//! - All 5 study modes (`Flashcard`, `MultipleChoice`, `Subjective`, `Random`, `WrongAnswerReview`)
//! - Grading, wrong-answer recording, SRS progression (`New -> Learning -> DueForReview -> Mastered`),
//!   wrong reset, and persistence across SQLite reopen
//! - Daily learning stats, consecutive study streak, offline pronunciation, CSV export/re-import,
//!   and JSON backup/restore roundtrip

use chrono::{Duration as ChronoDuration, Utc};

use atlas_core::{AtlasError, ConsentToken, EventBus, VocabularyId};
use atlas_storage::{SqliteStorage, StorageBackend};
use atlas_vocabulary::{
    export_vocabulary_backup, import_vocabulary_backup, parse_bulk_vocabulary_lines,
    DifficultyLevel, LearningStatus, LocalLearningEngine, LocalPronunciationService,
    OfflinePronunciationProvider, PartOfSpeech, PronunciationSource, QuizEngine, QuizSubmission,
    SimpleSrsEngine, SpacedRepetitionEngine, SqliteVocabularyLibrary, StudyMode,
    VocabularyCsvCodec, VocabularyEntry, VocabularyLibrary, DELETE_DECK_CONSENT_ACTION,
    DELETE_WORD_CONSENT_ACTION,
};

fn make_entry(
    deck_id: atlas_core::VocabularyDeckId,
    word: &str,
    meaning: &str,
    difficulty: Option<DifficultyLevel>,
) -> VocabularyEntry {
    VocabularyEntry {
        id: VocabularyId::new(),
        deck_id,
        word: word.to_owned(),
        meaning: meaning.to_owned(),
        pronunciation: None,
        example: None,
        part_of_speech: Some(PartOfSpeech::Noun),
        memo: None,
        difficulty,
        created_at: Utc::now(),
    }
}

#[tokio::test]
async fn deck_crud_all_import_paths_search_and_consent_deletion() {
    let dir = tempfile::tempdir().expect("tempdir");
    let storage = SqliteStorage::open_in_memory().expect("sqlite");
    storage.initialize().await.expect("init");
    let lib = SqliteVocabularyLibrary::new(storage);

    // 1. Create & rename deck
    let deck1 = lib
        .create_deck("Core English".to_owned(), Some("Daily words".to_owned()))
        .await
        .expect("create deck1");
    let renamed = lib
        .rename_deck(
            deck1.id,
            "Essential English".to_owned(),
            Some(Some("Updated desc".to_owned())),
        )
        .await
        .expect("rename deck1");
    assert_eq!(renamed.name, "Essential English");

    // 2. Direct add_word
    let direct = make_entry(
        deck1.id,
        "resilient",
        "회복력 있는",
        Some(DifficultyLevel::Medium),
    );
    lib.add_word(&direct).await.expect("add direct word");

    // 3. Bulk line import
    let (bulk_entries, bulk_invalid) = parse_bulk_vocabulary_lines(
        deck1.id,
        "ephemeral - 일시적인\npragmatic\t실용적인\nbadline\n",
    );
    assert_eq!(bulk_invalid, vec![3]);
    let bulk_report = lib
        .add_words_batch(deck1.id, &bulk_entries)
        .await
        .expect("bulk add");
    assert_eq!(bulk_report.imported_count, 2);

    // 4. CSV import (UTF-8 BOM + duplicate + invalid row; source CSV untouched)
    let csv_path = dir.path().join("words.csv");
    let csv_content = "\u{FEFF}word,meaning,pronunciation,example,part_of_speech,memo,difficulty\n\
                       resilient,회복력 있는,,,,dup,medium\n\
                       ubiquitous,\"어디에나 있는, 보편적인\",/juːˈbɪk.wɪ.təs/,\"Smartphones are ubiquitous.\",adjective,note,hard\n\
                       only_one_col\n";
    tokio::fs::write(&csv_path, csv_content)
        .await
        .expect("write csv");

    let csv_report = lib
        .import_csv(deck1.id, &csv_path)
        .await
        .expect("import csv");
    assert_eq!(csv_report.imported_count, 1);
    assert_eq!(csv_report.duplicate_words, vec!["resilient"]);
    assert_eq!(csv_report.invalid_rows, vec![4]);
    assert_eq!(
        tokio::fs::read_to_string(&csv_path)
            .await
            .expect("csv untouched"),
        csv_content
    );

    // 5. Search by English word & Korean meaning
    let en_hits = lib
        .search_words(Some(deck1.id), "ubiq")
        .await
        .expect("search en");
    assert_eq!(en_hits.len(), 1);
    assert_eq!(en_hits[0].word, "ubiquitous");

    let ko_hits = lib.search_words(None, "실용적인").await.expect("search ko");
    assert_eq!(ko_hits.len(), 1);
    assert_eq!(ko_hits[0].word, "pragmatic");

    // 6. Import from existing deck into deck2
    let deck2 = lib
        .create_deck("Review Copy".to_owned(), None)
        .await
        .expect("create deck2");
    let copy_report = lib
        .import_from_deck(deck1.id, deck2.id)
        .await
        .expect("import from deck");
    assert_eq!(copy_report.imported_count, 4);
    assert_eq!(lib.list_words(deck2.id).await.expect("list deck2").len(), 4);

    // 7. ConsentToken required for delete_word and delete_deck
    let wrong_consent = ConsentToken::confirm("delete_file").expect("wrong");
    assert!(matches!(
        lib.delete_word(direct.id, &wrong_consent).await,
        Err(AtlasError::ConsentRequired { .. })
    ));
    let del_word_consent =
        ConsentToken::confirm(DELETE_WORD_CONSENT_ACTION).expect("del word consent");
    lib.delete_word(direct.id, &del_word_consent)
        .await
        .expect("delete word");
    assert_eq!(lib.get_word(direct.id).await.expect("gone"), None);

    assert!(matches!(
        lib.delete_deck(deck2.id, &wrong_consent).await,
        Err(AtlasError::ConsentRequired { .. })
    ));
    let del_deck_consent =
        ConsentToken::confirm(DELETE_DECK_CONSENT_ACTION).expect("del deck consent");
    lib.delete_deck(deck2.id, &del_deck_consent)
        .await
        .expect("delete deck2");
    assert_eq!(lib.get_deck(deck2.id).await.expect("deck2 gone"), None);
}

#[tokio::test]
async fn all_five_study_modes_srs_progression_stats_streak_and_reopen_persistence() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("vocab_learning.db");

    let word_id: VocabularyId;
    let deck_id: atlas_core::VocabularyDeckId;
    let today = Utc::now();
    let yesterday = today - ChronoDuration::days(1);

    {
        let storage = SqliteStorage::open(&db_path).expect("open db");
        storage.initialize().await.expect("init");
        let lib = SqliteVocabularyLibrary::new(storage.clone());
        let engine = LocalLearningEngine::new(storage).with_events(EventBus::new(32));

        let deck = lib
            .create_deck("TOEFL".to_owned(), None)
            .await
            .expect("create deck");
        deck_id = deck.id;

        let w1 = make_entry(
            deck.id,
            "meticulous",
            "꼼꼼한",
            Some(DifficultyLevel::Medium),
        );
        let w2 = make_entry(deck.id, "candid", "솔직한", Some(DifficultyLevel::Easy));
        let w3 = make_entry(deck.id, "lucid", "명쾌한", Some(DifficultyLevel::Easy));
        let w4 = make_entry(deck.id, "tenacious", "끈질긴", Some(DifficultyLevel::Hard));
        word_id = w1.id;

        for w in [&w1, &w2, &w3, &w4] {
            lib.add_word(w).await.expect("add word");
        }

        // 1. All 5 StudyModes build_session
        let fc = engine
            .build_session(deck.id, StudyMode::Flashcard, 4)
            .await
            .expect("flashcard");
        assert_eq!(fc.len(), 4);
        assert!(fc[0].choices.is_empty());

        let mc = engine
            .build_session(deck.id, StudyMode::MultipleChoice, 4)
            .await
            .expect("multiple choice");
        assert_eq!(mc.len(), 4);
        assert!(mc.iter().all(|q| q.choices.len() >= 2));

        let subj = engine
            .build_session(deck.id, StudyMode::Subjective, 4)
            .await
            .expect("subjective");
        assert_eq!(subj.len(), 4);

        let rand_q = engine
            .build_session(deck.id, StudyMode::Random, 3)
            .await
            .expect("random");
        assert_eq!(rand_q.len(), 3);

        // 2. Grade wrong answer -> recorded in wrong_words & WrongAnswerReview session
        let wrong_grade = engine
            .grade(&QuizSubmission {
                vocabulary_id: w1.id,
                mode: StudyMode::Subjective,
                user_answer: "틀린 뜻".to_owned(),
            })
            .await
            .expect("grade wrong");
        assert!(!wrong_grade.is_correct);
        assert_eq!(wrong_grade.expected_meaning, "꼼꼼한");

        let wrong_list = engine
            .wrong_words(Some(deck.id))
            .await
            .expect("wrong words");
        assert!(wrong_list.iter().any(|w| w.id == w1.id));

        let wrong_session = engine
            .build_session(deck.id, StudyMode::WrongAnswerReview, 5)
            .await
            .expect("wrong review session");
        assert_eq!(wrong_session.len(), 1);
        assert_eq!(wrong_session[0].vocabulary_id, w1.id);

        // 3. Grade correct answer & verify SimpleSrsEngine New -> Learning -> DueForReview -> Mastered + wrong reset
        let srs = SimpleSrsEngine::new();
        let s0 = SimpleSrsEngine::initial_schedule(w2.id, yesterday);
        assert_eq!(s0.status, LearningStatus::New);
        let s1 = srs.compute_next(&s0, true, yesterday);
        assert_eq!(s1.status, LearningStatus::Learning);
        let s2 = srs.compute_next(&s1, true, yesterday);
        assert_eq!(s2.status, LearningStatus::DueForReview);
        let s3 = srs.compute_next(&s2, true, yesterday);
        let s4 = srs.compute_next(&s3, true, yesterday);
        let s5 = srs.compute_next(&s4, true, yesterday);
        assert_eq!(s5.status, LearningStatus::Mastered);
        let reset = srs.compute_next(&s5, false, today);
        assert_eq!(reset.status, LearningStatus::Learning);
        assert_eq!(reset.streak, 0);

        // 4. Record outcomes on yesterday + today to verify consecutive_days >= 2 & daily_stats
        engine
            .record_outcome_at(w2.id, StudyMode::Flashcard, true, yesterday)
            .await
            .expect("record yesterday");
        let correct_grade = engine
            .grade(&QuizSubmission {
                vocabulary_id: w2.id,
                mode: StudyMode::MultipleChoice,
                user_answer: "솔직한".to_owned(),
            })
            .await
            .expect("grade correct");
        assert!(correct_grade.is_correct);

        let stats = engine
            .daily_stats(today.date_naive())
            .await
            .expect("daily stats");
        assert!(stats.words_studied >= 2);
        assert!(stats.correct_count >= 1);
        assert!(stats.wrong_count >= 1);
        assert!(stats.consecutive_days >= 2);
    }

    // 5. Reopen SQLite from disk and verify learning schedule & wrong_words persisted
    {
        let reopened = SqliteStorage::open(&db_path).expect("reopen db");
        reopened.initialize().await.expect("init reopened");
        let engine = LocalLearningEngine::new(reopened);

        let sched = engine
            .get_schedule(word_id)
            .await
            .expect("get schedule")
            .expect("schedule persisted");
        assert_eq!(sched.wrong_count, 1);
        assert_eq!(
            engine
                .wrong_words(Some(deck_id))
                .await
                .expect("wrong words persisted")
                .len(),
            1
        );
    }
}

#[tokio::test]
async fn csv_export_reimport_json_backup_restore_and_offline_pronunciation() {
    let dir = tempfile::tempdir().expect("tempdir");

    // 1. Offline pronunciation service (local asset & platform TTS — zero network)
    let assets_dir = dir.path().join("pronunciation");
    tokio::fs::create_dir_all(&assets_dir)
        .await
        .expect("mkdir assets");
    tokio::fs::write(assets_dir.join("apple.mp3"), b"dummy-local-audio")
        .await
        .expect("write local asset");

    let local_pron =
        LocalPronunciationService::local_assets(&assets_dir).expect("local pronunciation");
    assert_eq!(local_pron.source(), PronunciationSource::LocalAsset);
    local_pron
        .pronounce_offline("apple")
        .await
        .expect("pronounce existing local asset");
    assert!(matches!(
        local_pron.pronounce_offline("nonexistent_word").await,
        Err(AtlasError::NotFound { .. })
    ));

    let tts_pron = LocalPronunciationService::platform_tts();
    assert_eq!(tts_pron.source(), PronunciationSource::OfflinePlatformTts);
    tts_pron
        .pronounce_offline("resilient")
        .await
        .expect("offline platform tts");

    // 2. CSV export -> re-import into fresh deck & JSON backup -> restore into fresh DB
    let storage1 = SqliteStorage::open_in_memory().expect("sqlite1");
    storage1.initialize().await.expect("init1");
    let lib1 = SqliteVocabularyLibrary::new(storage1);

    let deck = lib1
        .create_deck("Export Deck".to_owned(), Some("For backup test".to_owned()))
        .await
        .expect("create deck");
    lib1.add_word(&make_entry(
        deck.id,
        "concise",
        "간결한, 명확한",
        Some(DifficultyLevel::Easy),
    ))
    .await
    .expect("add concise");
    lib1.add_word(&make_entry(
        deck.id,
        "coherent",
        "일관성 있는",
        Some(DifficultyLevel::Medium),
    ))
    .await
    .expect("add coherent");

    let exported_csv = dir.path().join("exports").join("deck.csv");
    let exported_count = lib1
        .export_csv(deck.id, &exported_csv)
        .await
        .expect("export csv");
    assert_eq!(exported_count, 2);

    let deck_reimported = lib1
        .create_deck("Reimported".to_owned(), None)
        .await
        .expect("create reimported deck");
    let reimport_report = lib1
        .import_csv(deck_reimported.id, &exported_csv)
        .await
        .expect("reimport csv");
    assert_eq!(reimport_report.imported_count, 2);
    assert!(reimport_report.invalid_rows.is_empty());

    // JSON backup & restore into brand-new database
    let backup_json = dir.path().join("backups").join("vocab_backup.json");
    let manifest = export_vocabulary_backup(&lib1, &backup_json, false)
        .await
        .expect("export backup");
    assert_eq!(manifest.decks.len(), 2);
    assert_eq!(manifest.entries.len(), 4);

    let storage2 = SqliteStorage::open_in_memory().expect("sqlite2");
    storage2.initialize().await.expect("init2");
    let lib2 = SqliteVocabularyLibrary::new(storage2);

    let restore_report = import_vocabulary_backup(&lib2, &backup_json, false)
        .await
        .expect("import backup");
    assert_eq!(restore_report.decks_imported, 2);
    assert_eq!(restore_report.words_imported, 4);
    assert_eq!(lib2.list_decks().await.expect("decks restored").len(), 2);

    // Verify `overwrite_decks = false` leaves an existing deck completely untouched
    // (does not merge new backup words into it) while still importing a new deck.
    lib1.add_word(&make_entry(
        deck.id,
        "extra_word_in_backup",
        "추가 단어",
        Some(DifficultyLevel::Easy),
    ))
    .await
    .expect("add extra word to lib1");
    let brand_new_deck = lib1
        .create_deck("Brand New Deck".to_owned(), None)
        .await
        .expect("create brand new deck");
    lib1.add_word(&make_entry(
        brand_new_deck.id,
        "novel",
        "새로운",
        Some(DifficultyLevel::Easy),
    ))
    .await
    .expect("add novel");

    let backup_v2 = dir.path().join("backups").join("vocab_backup_v2.json");
    export_vocabulary_backup(&lib1, &backup_v2, false)
        .await
        .expect("export backup v2");

    let partial_restore = import_vocabulary_backup(&lib2, &backup_v2, false)
        .await
        .expect("restore v2 without overwrite");
    assert_eq!(partial_restore.decks_skipped, 2);
    assert_eq!(partial_restore.decks_imported, 1);
    assert_eq!(partial_restore.words_imported, 1);
    // Existing deck in lib2 still has only its original 2 words (not 3)
    assert_eq!(
        lib2.list_words(deck.id)
            .await
            .expect("deck untouched")
            .len(),
        2
    );
    assert_eq!(
        lib2.list_words(brand_new_deck.id)
            .await
            .expect("new deck imported")
            .len(),
        1
    );
}
