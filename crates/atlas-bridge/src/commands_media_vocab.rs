//! Soundboard, Vocabulary, and Settings commands on [`AtlasRuntime`].

use std::collections::HashMap;
use std::path::Path;

use chrono::{NaiveDate, Utc};

use atlas_core::{SoundId, VocabularyDeckId, VocabularyId};
use atlas_extensions::{ExtensionHost, ExtensionKind};
use atlas_search::{SearchDocument, SearchEngine, SearchTarget};
use atlas_soundboard::{
    export_library_manifest, import_library_manifest, AudioImporter, AudioLibrary, AudioPlayer,
    PlaybackMode, PlaybackOptions, PlaybackState, SoundImportMode, SoundLinkStatus,
    SoundMetadataUpdate, DELETE_SOUND_CONSENT_ACTION,
};
use atlas_storage::StorageBackend;
use atlas_vocabulary::{
    export_vocabulary_backup, import_vocabulary_backup, learning_status_to_storage_slug,
    parse_bulk_vocabulary_lines, pos_to_slug, slug_to_pos, DifficultyLevel,
    OfflinePronunciationProvider, PronunciationSource, QuizEngine, QuizSubmission, SrsSchedule,
    StudyMode, VocabularyCsvCodec, VocabularyEntry, VocabularyImportReport, VocabularyLibrary,
    DELETE_DECK_CONSENT_ACTION, DELETE_WORD_CONSENT_ACTION,
};

use crate::dto::{
    ActiveTrackDto, ConfirmIdDeleteRequest, DailyLearningStatsDto, DbBackupRequest,
    DbBackupResponse, DbHealthDto, DbIntegrityResponse, DbRestoreRequest, DbRestoreResponse,
    DeletedResponse, ExtensionSummaryDto, PlaybackStateDto, QuizQuestionDto, QuizSubmitResultDto,
    SettingsDto, SettingsUpdateRequest, SoundIdRequest, SoundItemDto, SoundboardBackupRequest,
    SoundboardBackupResponse, SoundboardDeleteRequest, SoundboardImportRequest, SoundboardListDto,
    SoundboardModeRequest, SoundboardRestoreRequest, SoundboardRestoreResponse,
    SoundboardSeekRequest, SoundboardShortcutRequest, SoundboardUpdateRequest,
    SoundboardVolumeRequest, SrsScheduleDto, VocabBackupRequest, VocabBackupResponse,
    VocabBuildQuizRequest, VocabCreateDeckRequest, VocabCsvExportResponse, VocabCsvPathRequest,
    VocabDailyStatsRequest, VocabDeleteDeckRequest, VocabImportBulkRequest,
    VocabImportFromDeckRequest, VocabListWordsRequest, VocabPronounceRequest,
    VocabPronounceResponse, VocabRenameDeckRequest, VocabRestoreRequest, VocabRestoreResponse,
    VocabSubmitAnswerRequest, VocabUpsertWordRequest, VocabularyDeckDto, VocabularyImportReportDto,
    VocabularyWordWithStatusDto,
};
use crate::error::{parse_uuid, require_consent, ApiError, ApiResult};
use crate::future_stubs::{AiStatusDto, SyncProvider};
use crate::runtime::{
    layout_mode_to_slug, parse_layout_mode, platform_to_slug, AtlasRuntime, SETTING_INDEX_ROOTS,
    SETTING_LAYOUT, SETTING_MAX_CONCURRENCY, SETTING_MAX_FILE_SIZE_MB, SETTING_THEME,
};

impl AtlasRuntime {
    // -----------------------------------------------------------------------
    // 7. Soundboard
    // -----------------------------------------------------------------------

    /// Lists all registered soundboard sounds together with live playback state.
    pub async fn soundboard_list(&self) -> ApiResult<SoundboardListDto> {
        let items = self.inner.sound_library.list_sounds(None).await?;
        let prefs = self.inner.settings.read().await.sound_prefs.clone();
        let sounds = items
            .into_iter()
            .map(|item| {
                let (vol, loop_en) = prefs.get(&item.id).copied().unwrap_or((1.0, false));
                sound_item_to_dto(item, vol, loop_en)
            })
            .collect();
        let playback_state = self.build_playback_state_dto().await?;
        Ok(SoundboardListDto {
            sounds,
            playback_state,
        })
    }

    /// Imports a local MP3 file using `reference_original` or `copy_to_library`.
    pub async fn soundboard_import_mp3(
        &self,
        req: SoundboardImportRequest,
    ) -> ApiResult<SoundItemDto> {
        let mode = match req.import_mode.trim() {
            "reference_original" => SoundImportMode::ReferenceOriginal,
            "copy_to_library" => SoundImportMode::CopyToLibrary,
            other => {
                return Err(ApiError::validation(format!(
                    "unknown import_mode '{other}'"
                )));
            }
        };
        let path = self.resolve_confined_path(&req.source_path, "source_path")?;
        let name = req
            .name
            .filter(|n| !n.trim().is_empty())
            .or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "Custom Sound".to_owned());

        let mut item = self
            .inner
            .sound_library
            .import_mp3(&path, name, req.category, mode)
            .await?;

        if let Some(shortcut) = req.shortcut.filter(|s| !s.trim().is_empty()) {
            item = self
                .inner
                .sound_library
                .update_metadata(
                    item.id,
                    SoundMetadataUpdate {
                        shortcut: Some(Some(shortcut)),
                        ..SoundMetadataUpdate::default()
                    },
                )
                .await?;
        }

        Ok(sound_item_to_dto(item, 1.0, false))
    }

    /// Updates soundboard item metadata and playback preferences (volume/loop/shortcut).
    pub async fn soundboard_update(&self, req: SoundboardUpdateRequest) -> ApiResult<SoundItemDto> {
        let id = SoundId::from_uuid(parse_uuid(&req.id, "id")?);
        if let Some(vol) = req.volume {
            if !vol.is_finite() || !(0.0..=1.0).contains(&vol) {
                return Err(ApiError::validation("volume must be within 0.0..=1.0"));
            }
        }
        let update = SoundMetadataUpdate {
            name: req.name,
            category: req.category.map(|c| {
                let t = c.trim();
                (!t.is_empty()).then(|| t.to_owned())
            }),
            shortcut: req.shortcut.map(|s| {
                let t = s.trim();
                (!t.is_empty()).then(|| t.to_owned())
            }),
            ..SoundMetadataUpdate::default()
        };
        let item = self.inner.sound_library.update_metadata(id, update).await?;

        let (vol, loop_en) = {
            let mut guard = self.inner.settings.write().await;
            let entry = guard.sound_prefs.entry(id).or_insert((1.0, false));
            if let Some(v) = req.volume {
                entry.0 = v;
            }
            if let Some(l) = req.loop_enabled {
                entry.1 = l;
            }
            *entry
        };

        Ok(sound_item_to_dto(item, vol, loop_en))
    }

    /// Deletes a sound from the library after explicit confirmation (`ConsentToken`).
    pub async fn soundboard_delete(
        &self,
        req: SoundboardDeleteRequest,
    ) -> ApiResult<DeletedResponse> {
        let consent = require_consent(DELETE_SOUND_CONSENT_ACTION, req.confirmed)?;
        let id = SoundId::from_uuid(parse_uuid(&req.id, "id")?);
        let _ = self.inner.sound_player.stop(id).await;
        self.inner.sound_library.delete_sound(id, &consent).await?;
        self.inner.settings.write().await.sound_prefs.remove(&id);
        Ok(DeletedResponse { deleted: true })
    }

    /// Starts (or resumes) playback of a sound.
    pub async fn soundboard_play(&self, req: SoundIdRequest) -> ApiResult<PlaybackStateDto> {
        let id = SoundId::from_uuid(parse_uuid(&req.id, "id")?);
        if let Some(voice) = self.inner.sound_player.voice_state(id).await {
            if voice.state == PlaybackState::Paused {
                self.inner.sound_player.resume(id).await?;
                return self.build_playback_state_dto().await;
            }
        }
        let (volume, loop_enabled) = self
            .inner
            .settings
            .read()
            .await
            .sound_prefs
            .get(&id)
            .copied()
            .unwrap_or((1.0, false));
        self.inner
            .sound_player
            .play(
                id,
                PlaybackOptions {
                    volume,
                    loop_enabled,
                    position_ms: 0,
                },
            )
            .await?;
        self.build_playback_state_dto().await
    }

    /// Pauses an active sound voice.
    pub async fn soundboard_pause(&self, req: SoundIdRequest) -> ApiResult<PlaybackStateDto> {
        let id = SoundId::from_uuid(parse_uuid(&req.id, "id")?);
        self.inner.sound_player.pause(id).await?;
        self.build_playback_state_dto().await
    }

    /// Stops an active or paused sound voice.
    pub async fn soundboard_stop(&self, req: SoundIdRequest) -> ApiResult<PlaybackStateDto> {
        let id = SoundId::from_uuid(parse_uuid(&req.id, "id")?);
        self.inner.sound_player.stop(id).await?;
        self.build_playback_state_dto().await
    }

    /// Stops all active sound voices immediately.
    pub async fn soundboard_stop_all(&self) -> ApiResult<PlaybackStateDto> {
        self.inner.sound_player.stop_all().await?;
        self.build_playback_state_dto().await
    }

    /// Seeks an active sound voice to `position_ms`.
    pub async fn soundboard_seek(&self, req: SoundboardSeekRequest) -> ApiResult<PlaybackStateDto> {
        let id = SoundId::from_uuid(parse_uuid(&req.id, "id")?);
        self.inner.sound_player.seek(id, req.position_ms).await?;
        self.build_playback_state_dto().await
    }

    /// Updates linear gain (`0.0..=1.0`) for a sound and its active voice if playing.
    pub async fn soundboard_set_volume(
        &self,
        req: SoundboardVolumeRequest,
    ) -> ApiResult<PlaybackStateDto> {
        let id = SoundId::from_uuid(parse_uuid(&req.id, "id")?);
        if !req.volume.is_finite() || !(0.0..=1.0).contains(&req.volume) {
            return Err(ApiError::validation("volume must be within 0.0..=1.0"));
        }
        {
            let mut guard = self.inner.settings.write().await;
            let entry = guard.sound_prefs.entry(id).or_insert((1.0, false));
            entry.0 = req.volume;
        }
        if self.inner.sound_player.voice_state(id).await.is_some() {
            self.inner.sound_player.set_volume(id, req.volume).await?;
        }
        self.build_playback_state_dto().await
    }

    /// Switches playback concurrency policy (`concurrent` vs `exclusive`).
    pub async fn soundboard_set_mode(
        &self,
        req: SoundboardModeRequest,
    ) -> ApiResult<PlaybackStateDto> {
        let max_voices = self.inner.config.resource_limits.max_concurrent_sounds;
        let mode = match req.mode.trim() {
            "concurrent" => PlaybackMode::Concurrent { max_voices },
            "exclusive" => PlaybackMode::Exclusive,
            other => {
                return Err(ApiError::validation(format!(
                    "unknown playback mode '{other}'"
                )));
            }
        };
        self.inner.sound_player.set_playback_mode(mode).await?;
        self.build_playback_state_dto().await
    }

    /// Triggers playback for the sound bound to `shortcut`.
    pub async fn soundboard_trigger_shortcut(
        &self,
        req: SoundboardShortcutRequest,
    ) -> ApiResult<PlaybackStateDto> {
        let _ = self
            .inner
            .sound_player
            .play_by_shortcut(&req.shortcut, PlaybackOptions::default())
            .await?;
        self.build_playback_state_dto().await
    }

    /// Exports soundboard metadata manifest JSON to `destination_path`.
    pub async fn soundboard_backup(
        &self,
        req: SoundboardBackupRequest,
    ) -> ApiResult<SoundboardBackupResponse> {
        let dest = self.resolve_confined_write_path(&req.destination_path, "destination_path")?;
        let sounds = self.inner.sound_library.list_sounds(None).await?;
        let manifest = export_library_manifest(&sounds, &dest, true).await?;
        Ok(SoundboardBackupResponse {
            exported_count: manifest.sounds.len(),
            path: dest.display().to_string(),
        })
    }

    /// Restores soundboard metadata manifest JSON from `manifest_path`.
    pub async fn soundboard_restore(
        &self,
        req: SoundboardRestoreRequest,
    ) -> ApiResult<SoundboardRestoreResponse> {
        let manifest_path = self.resolve_confined_path(&req.manifest_path, "manifest_path")?;
        let report =
            import_library_manifest(&self.inner.storage, &manifest_path, req.overwrite_existing)
                .await?;
        Ok(SoundboardRestoreResponse {
            imported_count: report.imported,
            skipped_count: report.skipped_existing,
            broken_links: report
                .broken_links
                .into_iter()
                .map(|id| id.to_string())
                .collect(),
        })
    }

    async fn build_playback_state_dto(&self) -> ApiResult<PlaybackStateDto> {
        let mode = self.inner.sound_player.playback_mode().await;
        let (mode_str, max_concurrent) = match mode {
            PlaybackMode::Concurrent { max_voices } => ("concurrent", max_voices),
            PlaybackMode::Exclusive => ("exclusive", 1),
        };
        let voices = self.inner.sound_player.all_voices().await;
        let all_sounds = self.inner.sound_library.list_sounds(None).await?;
        let name_map: HashMap<SoundId, String> =
            all_sounds.into_iter().map(|s| (s.id, s.name)).collect();

        let active_tracks = voices
            .into_iter()
            .map(|v| {
                let status = match v.state {
                    PlaybackState::Playing => "playing",
                    PlaybackState::Paused => "paused",
                    PlaybackState::Stopped => "stopped",
                };
                ActiveTrackDto {
                    sound_id: v.sound_id.to_string(),
                    name: name_map
                        .get(&v.sound_id)
                        .cloned()
                        .unwrap_or_else(|| "Sound".to_owned()),
                    status: status.to_owned(),
                    position_ms: v.options.position_ms,
                    duration_ms: v.duration_ms,
                    volume: v.options.volume,
                    loop_enabled: v.options.loop_enabled,
                }
            })
            .collect();

        Ok(PlaybackStateDto {
            mode: mode_str.to_owned(),
            active_tracks,
            max_concurrent,
        })
    }

    // -----------------------------------------------------------------------
    // 8. Vocabulary
    // -----------------------------------------------------------------------

    /// Lists all vocabulary decks with word and due review counts.
    pub async fn vocab_list_decks(&self) -> ApiResult<Vec<VocabularyDeckDto>> {
        let decks = self.inner.vocab_library.list_decks().await?;
        let due_all = self.inner.learning.due_words(None, Utc::now()).await?;
        let mut due_by_deck: HashMap<VocabularyDeckId, usize> = HashMap::new();
        for w in due_all {
            *due_by_deck.entry(w.deck_id).or_default() += 1;
        }

        let mut out = Vec::with_capacity(decks.len());
        for d in decks {
            let word_count = self.inner.vocab_library.list_words(d.id).await?.len();
            let due_count = due_by_deck.get(&d.id).copied().unwrap_or(0);
            out.push(VocabularyDeckDto {
                id: d.id.to_string(),
                name: d.name,
                description: d.description,
                word_count,
                due_count,
                created_at: d.created_at.to_rfc3339(),
            });
        }
        Ok(out)
    }

    /// Creates a new vocabulary deck.
    pub async fn vocab_create_deck(
        &self,
        req: VocabCreateDeckRequest,
    ) -> ApiResult<VocabularyDeckDto> {
        let deck = self
            .inner
            .vocab_library
            .create_deck(req.name, req.description)
            .await?;
        Ok(VocabularyDeckDto {
            id: deck.id.to_string(),
            name: deck.name,
            description: deck.description,
            word_count: 0,
            due_count: 0,
            created_at: deck.created_at.to_rfc3339(),
        })
    }

    /// Renames a vocabulary deck and optionally updates its description.
    pub async fn vocab_rename_deck(
        &self,
        req: VocabRenameDeckRequest,
    ) -> ApiResult<VocabularyDeckDto> {
        let deck_id = VocabularyDeckId::from_uuid(parse_uuid(&req.deck_id, "deck_id")?);
        let deck = self
            .inner
            .vocab_library
            .rename_deck(deck_id, req.new_name, req.new_description.map(Some))
            .await?;
        let word_count = self.inner.vocab_library.list_words(deck.id).await?.len();
        let due_count = self
            .inner
            .learning
            .due_words(Some(deck.id), Utc::now())
            .await?
            .len();
        Ok(VocabularyDeckDto {
            id: deck.id.to_string(),
            name: deck.name,
            description: deck.description,
            word_count,
            due_count,
            created_at: deck.created_at.to_rfc3339(),
        })
    }

    /// Deletes a vocabulary deck after explicit confirmation (`ConsentToken`).
    pub async fn vocab_delete_deck(
        &self,
        req: VocabDeleteDeckRequest,
    ) -> ApiResult<DeletedResponse> {
        let consent = require_consent(DELETE_DECK_CONSENT_ACTION, req.confirmed)?;
        let deck_id = VocabularyDeckId::from_uuid(parse_uuid(&req.deck_id, "deck_id")?);
        self.inner
            .vocab_library
            .delete_deck(deck_id, &consent)
            .await?;
        if let Err(err) = self.inner.search.rebuild_index().await {
            tracing::warn!(error = %err, "search index rebuild failed after vocab_delete_deck");
        }
        Ok(DeletedResponse { deleted: true })
    }

    /// Lists or searches vocabulary words enriched with current SRS mastery status.
    pub async fn vocab_list_words(
        &self,
        req: VocabListWordsRequest,
    ) -> ApiResult<Vec<VocabularyWordWithStatusDto>> {
        let deck_id = match req.deck_id.as_deref() {
            Some(raw) if !raw.trim().is_empty() => {
                Some(VocabularyDeckId::from_uuid(parse_uuid(raw, "deck_id")?))
            }
            _ => None,
        };
        let query = req.query.as_deref().unwrap_or("");
        let words = self
            .inner
            .vocab_library
            .search_words(deck_id, query)
            .await?;
        let mut out = Vec::with_capacity(words.len());
        for entry in words {
            let sched = self.inner.learning.get_schedule(entry.id).await?;
            out.push(vocab_entry_to_dto(entry, sched.as_ref()));
        }
        Ok(out)
    }

    /// Adds a single vocabulary entry to a deck and indexes it in Tantivy Search.
    pub async fn vocab_add_word(
        &self,
        req: VocabUpsertWordRequest,
    ) -> ApiResult<VocabularyWordWithStatusDto> {
        let deck_id = VocabularyDeckId::from_uuid(parse_uuid(&req.deck_id, "deck_id")?);
        let entry = build_vocab_entry(VocabularyId::new(), deck_id, req)?;
        self.inner.vocab_library.add_word(&entry).await?;
        if let Err(err) = self.index_vocab_in_search(&entry).await {
            tracing::warn!(error = %err.message, "search index update failed after vocab_add_word");
        }
        let saved = self
            .inner
            .vocab_library
            .get_word(entry.id)
            .await?
            .unwrap_or(entry);
        Ok(vocab_entry_to_dto(saved, None))
    }

    /// Updates an existing vocabulary entry and refreshes its search document.
    pub async fn vocab_update_word(
        &self,
        req: VocabUpsertWordRequest,
    ) -> ApiResult<VocabularyWordWithStatusDto> {
        let raw_id = req
            .id
            .as_deref()
            .ok_or_else(|| ApiError::validation("id is required for vocab_update_word"))?;
        let id = VocabularyId::from_uuid(parse_uuid(raw_id, "id")?);
        let deck_id = VocabularyDeckId::from_uuid(parse_uuid(&req.deck_id, "deck_id")?);
        let entry = build_vocab_entry(id, deck_id, req)?;
        self.inner.vocab_library.update_word(&entry).await?;
        if let Err(err) = self.index_vocab_in_search(&entry).await {
            tracing::warn!(error = %err.message, "search index update failed after vocab_update_word");
        }
        let saved = self
            .inner
            .vocab_library
            .get_word(id)
            .await?
            .unwrap_or(entry);
        let sched = self.inner.learning.get_schedule(id).await?;
        Ok(vocab_entry_to_dto(saved, sched.as_ref()))
    }

    /// Deletes a vocabulary word after explicit confirmation (`ConsentToken`).
    pub async fn vocab_delete_word(
        &self,
        req: ConfirmIdDeleteRequest,
    ) -> ApiResult<DeletedResponse> {
        let consent = require_consent(DELETE_WORD_CONSENT_ACTION, req.confirmed)?;
        let id = VocabularyId::from_uuid(parse_uuid(&req.id, "id")?);
        self.inner.vocab_library.delete_word(id, &consent).await?;
        if let Err(err) = self
            .inner
            .search
            .remove_document(&format!("vocab:{id}"))
            .await
        {
            tracing::warn!(error = %err, "search document removal failed after vocab_delete_word");
        }
        Ok(DeletedResponse { deleted: true })
    }

    /// Bulk-imports multi-line vocabulary entries into `deck_id` (spec.md 12.4 method #2).
    pub async fn vocab_import_bulk(
        &self,
        req: VocabImportBulkRequest,
    ) -> ApiResult<VocabularyImportReportDto> {
        let deck_id = VocabularyDeckId::from_uuid(parse_uuid(&req.deck_id, "deck_id")?);
        let (parsed, parse_invalid) = parse_bulk_vocabulary_lines(deck_id, &req.raw_lines);
        let invalid_set: std::collections::HashSet<usize> = parse_invalid.iter().copied().collect();
        let parsed_line_numbers: Vec<usize> = req
            .raw_lines
            .lines()
            .enumerate()
            .filter_map(|(idx, line)| {
                let line_num = idx + 1;
                (!line.trim().is_empty() && !invalid_set.contains(&line_num)).then_some(line_num)
            })
            .collect();
        let report = self
            .inner
            .vocab_library
            .add_words_batch(deck_id, &parsed)
            .await?;
        let mut invalid_rows = parse_invalid;
        for batch_row in report.invalid_rows {
            if let Some(&orig_line) = batch_row
                .checked_sub(1)
                .and_then(|i| parsed_line_numbers.get(i))
            {
                invalid_rows.push(orig_line);
            } else {
                invalid_rows.push(batch_row);
            }
        }
        invalid_rows.sort_unstable();
        invalid_rows.dedup();
        if let Err(err) = self.inner.search.rebuild_index().await {
            tracing::warn!(error = %err, "search index rebuild failed after vocab_import_bulk");
        }
        Ok(VocabularyImportReportDto {
            imported_count: report.imported_count,
            duplicate_words: report.duplicate_words,
            invalid_rows,
        })
    }

    /// Imports vocabulary rows from a local CSV file (spec.md 12.4 method #3).
    pub async fn vocab_import_csv(
        &self,
        req: VocabCsvPathRequest,
    ) -> ApiResult<VocabularyImportReportDto> {
        let deck_id = VocabularyDeckId::from_uuid(parse_uuid(&req.deck_id, "deck_id")?);
        let csv_path = self.resolve_confined_path(&req.csv_path, "csv_path")?;
        let report = self
            .inner
            .vocab_library
            .import_csv(deck_id, &csv_path)
            .await?;
        if let Err(err) = self.inner.search.rebuild_index().await {
            tracing::warn!(error = %err, "search index rebuild failed after vocab_import_csv");
        }
        Ok(import_report_to_dto(report))
    }

    /// Exports a deck to a local RFC 4180 CSV file (spec.md 12.9).
    pub async fn vocab_export_csv(
        &self,
        req: VocabCsvPathRequest,
    ) -> ApiResult<VocabCsvExportResponse> {
        let deck_id = VocabularyDeckId::from_uuid(parse_uuid(&req.deck_id, "deck_id")?);
        let csv_path = self.resolve_confined_write_path(&req.csv_path, "csv_path")?;
        let exported_count = self
            .inner
            .vocab_library
            .export_csv(deck_id, &csv_path)
            .await?;
        Ok(VocabCsvExportResponse {
            exported_count,
            path: csv_path.display().to_string(),
        })
    }

    /// Imports unique words from another existing deck (spec.md 12.4 method #4).
    pub async fn vocab_import_from_deck(
        &self,
        req: VocabImportFromDeckRequest,
    ) -> ApiResult<VocabularyImportReportDto> {
        let src = VocabularyDeckId::from_uuid(parse_uuid(&req.source_deck_id, "source_deck_id")?);
        let dst = VocabularyDeckId::from_uuid(parse_uuid(&req.target_deck_id, "target_deck_id")?);
        let report = self.inner.vocab_library.import_from_deck(src, dst).await?;
        if let Err(err) = self.inner.search.rebuild_index().await {
            tracing::warn!(error = %err, "search index rebuild failed after vocab_import_from_deck");
        }
        Ok(import_report_to_dto(report))
    }

    /// Generates quiz/flashcard questions for any of the 5 study modes (spec.md 12.5).
    pub async fn vocab_build_quiz(
        &self,
        req: VocabBuildQuizRequest,
    ) -> ApiResult<Vec<QuizQuestionDto>> {
        let deck_id = VocabularyDeckId::from_uuid(parse_uuid(&req.deck_id, "deck_id")?);
        let mode = parse_study_mode(&req.mode)?;
        let questions = self
            .inner
            .learning
            .build_session(deck_id, mode, req.count)
            .await?;

        let mut out = Vec::with_capacity(questions.len());
        for q in questions {
            let expected_meaning = self
                .inner
                .vocab_library
                .get_word(q.vocabulary_id)
                .await?
                .map(|w| w.meaning)
                .unwrap_or_default();
            out.push(QuizQuestionDto {
                vocabulary_id: q.vocabulary_id.to_string(),
                mode: study_mode_to_ipc_slug(q.mode).to_owned(),
                prompt_word: q.prompt_word,
                expected_meaning,
                choices: q.choices,
            });
        }
        Ok(out)
    }

    /// Grades a quiz submission or records a flashcard memorization outcome and updates SRS.
    pub async fn vocab_submit_answer(
        &self,
        req: VocabSubmitAnswerRequest,
    ) -> ApiResult<QuizSubmitResultDto> {
        let vocab_id = VocabularyId::from_uuid(parse_uuid(&req.vocabulary_id, "vocabulary_id")?);
        let mode = parse_study_mode(&req.mode)?;

        if mode == StudyMode::Flashcard {
            if let Some(memorized) = req.memorized {
                let word = self
                    .inner
                    .vocab_library
                    .get_word(vocab_id)
                    .await?
                    .ok_or_else(|| ApiError::new("not_found", "vocabulary word not found"))?;
                let sched = self
                    .inner
                    .learning
                    .record_flashcard_outcome(vocab_id, memorized)
                    .await?;
                return Ok(QuizSubmitResultDto {
                    vocabulary_id: vocab_id.to_string(),
                    is_correct: memorized,
                    expected_meaning: word.meaning,
                    schedule: srs_schedule_to_dto(sched),
                });
            }
        }

        let user_answer = req.user_answer.unwrap_or_default();
        let grade = self
            .inner
            .learning
            .grade(&QuizSubmission {
                vocabulary_id: vocab_id,
                mode,
                user_answer,
            })
            .await?;
        let sched = self
            .inner
            .learning
            .get_schedule(vocab_id)
            .await?
            .ok_or_else(|| ApiError::new("internal", "schedule missing after grading"))?;

        Ok(QuizSubmitResultDto {
            vocabulary_id: vocab_id.to_string(),
            is_correct: grade.is_correct,
            expected_meaning: grade.expected_meaning,
            schedule: srs_schedule_to_dto(sched),
        })
    }

    /// Returns daily vocabulary learning stats and consecutive daily streak.
    pub async fn vocab_daily_stats(
        &self,
        req: VocabDailyStatsRequest,
    ) -> ApiResult<DailyLearningStatsDto> {
        let date = match req.date.as_deref() {
            Some(raw) if !raw.trim().is_empty() => {
                NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d")
                    .map_err(|_| ApiError::validation("date must be in YYYY-MM-DD format"))?
            }
            _ => Utc::now().date_naive(),
        };
        let stats = self.inner.learning.daily_stats(date).await?;
        Ok(DailyLearningStatsDto {
            date: stats.date.format("%Y-%m-%d").to_string(),
            words_studied: stats.words_studied,
            correct_count: stats.correct_count,
            wrong_count: stats.wrong_count,
            accuracy_rate: stats.accuracy_rate,
            due_review_count: stats.due_review_count,
            consecutive_days: stats.consecutive_days,
        })
    }

    /// Triggers strictly offline pronunciation (local asset or platform TTS, zero online API).
    pub async fn vocab_pronounce_offline(
        &self,
        req: VocabPronounceRequest,
    ) -> ApiResult<VocabPronounceResponse> {
        self.inner
            .pronunciation
            .pronounce_offline(&req.word)
            .await?;
        let source = match self.inner.pronunciation.source() {
            PronunciationSource::LocalAsset => "local_asset",
            PronunciationSource::OfflinePlatformTts => "offline_platform_tts",
        };
        Ok(VocabPronounceResponse {
            source: source.to_owned(),
            backend: self
                .inner
                .pronunciation
                .offline_tts_backend_name()
                .to_owned(),
            spoken: true,
        })
    }

    /// Exports all vocabulary decks and entries to a local JSON backup.
    pub async fn vocab_backup(&self, req: VocabBackupRequest) -> ApiResult<VocabBackupResponse> {
        let dest = self.resolve_confined_write_path(&req.destination_path, "destination_path")?;
        let manifest = export_vocabulary_backup(&self.inner.vocab_library, &dest, true).await?;
        Ok(VocabBackupResponse {
            decks_exported: manifest.decks.len(),
            words_exported: manifest.entries.len(),
            path: dest.display().to_string(),
        })
    }

    /// Restores vocabulary decks and entries from a local JSON backup.
    pub async fn vocab_restore(&self, req: VocabRestoreRequest) -> ApiResult<VocabRestoreResponse> {
        let backup_path = self.resolve_confined_path(&req.backup_path, "backup_path")?;
        let report =
            import_vocabulary_backup(&self.inner.vocab_library, &backup_path, req.overwrite_decks)
                .await?;
        if let Err(err) = self.inner.search.rebuild_index().await {
            tracing::warn!(error = %err, "search index rebuild failed after vocab_restore");
        }
        Ok(VocabRestoreResponse {
            decks_created: report.decks_imported,
            decks_skipped: report.decks_skipped,
            words_imported: report.words_imported,
            duplicate_words: report.duplicate_words,
        })
    }

    async fn index_vocab_in_search(&self, entry: &VocabularyEntry) -> ApiResult<()> {
        let mut body_parts = vec![entry.meaning.clone()];
        if let Some(ex) = &entry.example {
            body_parts.push(ex.clone());
        }
        if let Some(memo) = &entry.memo {
            body_parts.push(memo.clone());
        }
        self.inner
            .search
            .index_document(&SearchDocument {
                doc_id: format!("vocab:{}", entry.id),
                target: SearchTarget::Vocabulary,
                title: entry.word.clone(),
                body: Some(body_parts.join(" | ")),
                path: None,
                extension: None,
                size_bytes: None,
                modified_at: Some(entry.created_at),
                tag_ids: Vec::new(),
                collection_ids: Vec::new(),
            })
            .await?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // 9. Settings
    // -----------------------------------------------------------------------

    /// Returns complete application settings, extension manifests, disabled Future AI/Sync,
    /// and SQLite database health diagnostics.
    pub async fn settings_get(&self) -> ApiResult<SettingsDto> {
        let (theme, layout_mode, max_concurrency, max_file_size_mb, indexed_roots) = {
            let g = self.inner.settings.read().await;
            (
                g.theme.clone(),
                g.layout_mode,
                g.max_concurrency,
                g.max_file_size_mb,
                g.indexed_roots
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>(),
            )
        };
        let extensions = self
            .inner
            .extension_host
            .list_extensions()
            .await?
            .into_iter()
            .map(|m| ExtensionSummaryDto {
                id: m.id.to_string(),
                name: m.name,
                version: m.version,
                kind: extension_kind_to_slug(m.kind).to_owned(),
                enabled: m.security_verified,
                security_verified: m.security_verified,
                license: m.license,
            })
            .collect();
        let sync_status = self.inner.sync_provider.status().await?;
        let ai_status = AiStatusDto::disabled();
        let db_health = self.inner.storage.health_check().await?;

        Ok(SettingsDto {
            theme,
            layout_mode: layout_mode_to_slug(layout_mode).to_owned(),
            dual_panel_supported: self.inner.dual_panel.is_some(),
            platform: platform_to_slug(self.inner.config.platform).to_owned(),
            max_concurrency,
            max_file_size_mb,
            indexed_roots,
            ai_enabled: self.inner.config.ai_enabled,
            extensions,
            sync_status,
            ai_status,
            db_health: DbHealthDto {
                integrity_ok: db_health.integrity_ok,
                schema_version: db_health.schema_version,
                db_path: self.inner.config.database_path.display().to_string(),
            },
        })
    }

    /// Updates theme, platform-safe layout mode, resource bounds, and indexed roots.
    pub async fn settings_update(&self, req: SettingsUpdateRequest) -> ApiResult<SettingsDto> {
        if let Some(theme) = &req.theme {
            if theme != "light" && theme != "dark" {
                return Err(ApiError::validation("theme must be 'light' or 'dark'"));
            }
        }
        let parsed_layout = match req.layout_mode.as_deref() {
            Some(raw) => {
                let mode = parse_layout_mode(raw)?;
                if self.inner.config.platform.is_mobile()
                    && mode != atlas_core::UiLayoutMode::MobileSinglePanel
                {
                    return Err(ApiError::validation(
                        "Android requires mobile_single_panel layout (spec.md 7.2 & 13.4)",
                    ));
                }
                Some(mode)
            }
            None => None,
        };
        if let Some(c) = req.max_concurrency {
            if c == 0 || c > 64 {
                return Err(ApiError::validation("max_concurrency must be 1..=64"));
            }
        }
        if let Some(mb) = req.max_file_size_mb {
            if mb == 0 || mb > 4096 {
                return Err(ApiError::validation("max_file_size_mb must be 1..=4096"));
            }
        }

        let resolved_roots = match req.indexed_roots {
            Some(roots) => {
                let mut out = Vec::with_capacity(roots.len());
                for r in roots {
                    out.push(self.inner.explorer.resolve_path(Path::new(&r))?);
                }
                Some(out)
            }
            None => None,
        };

        if let Some(theme) = &req.theme {
            if let Ok(json) = serde_json::to_string(theme) {
                self.persist_setting(SETTING_THEME, json).await?;
            }
        }
        if let Some(layout) = parsed_layout {
            if let Ok(json) = serde_json::to_string(layout_mode_to_slug(layout)) {
                self.persist_setting(SETTING_LAYOUT, json).await?;
            }
        }
        if let Some(c) = req.max_concurrency {
            if let Ok(json) = serde_json::to_string(&c) {
                self.persist_setting(SETTING_MAX_CONCURRENCY, json).await?;
            }
        }
        if let Some(mb) = req.max_file_size_mb {
            if let Ok(json) = serde_json::to_string(&mb) {
                self.persist_setting(SETTING_MAX_FILE_SIZE_MB, json).await?;
            }
        }
        if let Some(roots) = &resolved_roots {
            if let Ok(json) = serde_json::to_string(roots) {
                self.persist_setting(SETTING_INDEX_ROOTS, json).await?;
            }
        }

        {
            let mut g = self.inner.settings.write().await;
            if let Some(theme) = req.theme {
                g.theme = theme;
            }
            if let Some(layout) = parsed_layout {
                g.layout_mode = layout;
            }
            if let Some(c) = req.max_concurrency {
                g.max_concurrency = c;
            }
            if let Some(mb) = req.max_file_size_mb {
                g.max_file_size_mb = mb;
            }
            if let Some(roots) = resolved_roots {
                g.indexed_roots = roots;
            }
        }

        self.settings_get().await
    }

    /// Runs `PRAGMA integrity_check` on the SQLite database.
    pub async fn settings_db_integrity(&self) -> ApiResult<DbIntegrityResponse> {
        let health = self.inner.storage.health_check().await?;
        Ok(DbIntegrityResponse {
            integrity_ok: health.integrity_ok,
            schema_version: health.schema_version,
            checked_at: Utc::now().to_rfc3339(),
        })
    }

    /// Creates a consistent local SQLite database backup.
    pub async fn settings_db_backup(&self, req: DbBackupRequest) -> ApiResult<DbBackupResponse> {
        let dest = self.resolve_confined_write_path(&req.destination_path, "destination_path")?;
        let meta = self.inner.storage.backup(&dest).await?;
        Ok(DbBackupResponse {
            path: meta.path.display().to_string(),
            backed_up: true,
        })
    }

    /// Restores the SQLite database from a verified backup after explicit user confirmation.
    pub async fn settings_db_restore(&self, req: DbRestoreRequest) -> ApiResult<DbRestoreResponse> {
        let _consent = require_consent("restore_database", req.confirmed)?;
        let backup_path = self.resolve_confined_write_path(&req.backup_path, "backup_path")?;
        self.inner.storage.restore(&backup_path).await?;
        self.reload_persisted_settings().await?;
        if let Err(err) = self.inner.search.rebuild_index().await {
            tracing::warn!(error = %err, "search index rebuild failed after settings_db_restore");
        }
        let integrity_ok = self.inner.storage.integrity_check().await?;
        Ok(DbRestoreResponse {
            restored: true,
            integrity_ok,
        })
    }
}

fn sound_item_to_dto(
    item: atlas_soundboard::SoundItem,
    volume: f32,
    loop_enabled: bool,
) -> SoundItemDto {
    let is_default = item.category.as_deref() == Some("Built-in");
    SoundItemDto {
        id: item.id.to_string(),
        name: item.name,
        file_path: item.file_path.display().to_string(),
        category: item.category.unwrap_or_else(|| "Custom".to_owned()),
        duration_ms: item.duration_ms,
        volume,
        loop_enabled,
        shortcut: item.shortcut,
        is_default,
        is_broken: item.link_status == SoundLinkStatus::MissingSource,
    }
}

fn vocab_entry_to_dto(
    entry: VocabularyEntry,
    schedule: Option<&SrsSchedule>,
) -> VocabularyWordWithStatusDto {
    let (status, streak, wrong_count, next_review_at) = match schedule {
        Some(s) => (
            learning_status_to_storage_slug(s.status).to_owned(),
            s.streak,
            s.wrong_count,
            Some(s.next_review_at.to_rfc3339()),
        ),
        None => ("new".to_owned(), 0, 0, None),
    };
    VocabularyWordWithStatusDto {
        id: entry.id.to_string(),
        deck_id: entry.deck_id.to_string(),
        word: entry.word,
        meaning: entry.meaning,
        pronunciation: entry.pronunciation,
        example: entry.example,
        part_of_speech: entry.part_of_speech.map(|p| pos_to_slug(p).to_owned()),
        memo: entry.memo,
        difficulty: entry.difficulty.map(|d| difficulty_to_slug(d).to_owned()),
        status,
        streak,
        wrong_count,
        next_review_at,
        created_at: entry.created_at.to_rfc3339(),
    }
}

fn build_vocab_entry(
    id: VocabularyId,
    deck_id: VocabularyDeckId,
    req: VocabUpsertWordRequest,
) -> ApiResult<VocabularyEntry> {
    let part_of_speech = match req.part_of_speech.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(
            slug_to_pos(raw)
                .ok_or_else(|| ApiError::validation(format!("unknown part_of_speech '{raw}'")))?,
        ),
        _ => None,
    };
    let difficulty = match req.difficulty.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(parse_difficulty(raw)?),
        _ => None,
    };
    Ok(VocabularyEntry {
        id,
        deck_id,
        word: req.word,
        meaning: req.meaning,
        pronunciation: req
            .pronunciation
            .and_then(|s| (!s.trim().is_empty()).then(|| s.trim().to_owned())),
        example: req
            .example
            .and_then(|s| (!s.trim().is_empty()).then(|| s.trim().to_owned())),
        part_of_speech,
        memo: req
            .memo
            .and_then(|s| (!s.trim().is_empty()).then(|| s.trim().to_owned())),
        difficulty,
        created_at: Utc::now(),
    })
}

fn difficulty_to_slug(d: DifficultyLevel) -> &'static str {
    match d {
        DifficultyLevel::Easy => "easy",
        DifficultyLevel::Medium => "medium",
        DifficultyLevel::Hard => "hard",
    }
}

fn parse_difficulty(raw: &str) -> ApiResult<DifficultyLevel> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "easy" | "1" | "2" => Ok(DifficultyLevel::Easy),
        "medium" | "3" => Ok(DifficultyLevel::Medium),
        "hard" | "4" | "5" => Ok(DifficultyLevel::Hard),
        other => Err(ApiError::validation(format!(
            "unknown difficulty '{other}'"
        ))),
    }
}

fn parse_study_mode(raw: &str) -> ApiResult<StudyMode> {
    match raw.trim() {
        "flashcard" => Ok(StudyMode::Flashcard),
        "multiple_choice" => Ok(StudyMode::MultipleChoice),
        "subjective" => Ok(StudyMode::Subjective),
        "random" => Ok(StudyMode::Random),
        "wrong_answer_review" | "wrong_review" => Ok(StudyMode::WrongAnswerReview),
        other => Err(ApiError::validation(format!(
            "unknown study mode '{other}'"
        ))),
    }
}

fn study_mode_to_ipc_slug(mode: StudyMode) -> &'static str {
    match mode {
        StudyMode::Flashcard => "flashcard",
        StudyMode::MultipleChoice => "multiple_choice",
        StudyMode::Subjective => "subjective",
        StudyMode::Random => "random",
        StudyMode::WrongAnswerReview => "wrong_answer_review",
    }
}

fn srs_schedule_to_dto(s: SrsSchedule) -> SrsScheduleDto {
    SrsScheduleDto {
        vocabulary_id: s.vocabulary_id.to_string(),
        status: learning_status_to_storage_slug(s.status).to_owned(),
        interval_days: s.interval_days,
        streak: s.streak,
        wrong_count: s.wrong_count,
        next_review_at: s.next_review_at.to_rfc3339(),
    }
}

fn extension_kind_to_slug(kind: ExtensionKind) -> &'static str {
    match kind {
        ExtensionKind::FileParser => "file_parser",
        ExtensionKind::FilePreview => "file_preview",
        ExtensionKind::FileFormatSupport => "file_format_support",
        ExtensionKind::CustomFeature => "custom_feature",
        ExtensionKind::FutureLocalAi => "future_local_ai",
    }
}

fn import_report_to_dto(r: VocabularyImportReport) -> VocabularyImportReportDto {
    VocabularyImportReportDto {
        imported_count: r.imported_count,
        duplicate_words: r.duplicate_words,
        invalid_rows: r.invalid_rows,
    }
}
