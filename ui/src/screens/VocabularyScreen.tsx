import React, { useCallback, useEffect, useState } from "react";
import type { AtlasClient } from "../api/atlasClient";
import type {
  DailyLearningStatsDto,
  QuizQuestionDto,
  VocabularyDeckDto,
  VocabularyWordWithStatusDto,
} from "../api/types";
import { ConsentDialog } from "../components/ConsentDialog";
import { joinDataPath } from "../utils/paths";
import type { PlatformKind } from "../utils/platform";

export interface VocabularyScreenProps {
  client: AtlasClient;
  dataDir?: string;
  platform?: PlatformKind;
}

const STUDY_MODES = [
  { value: "flashcard", label: "Flashcard" },
  { value: "multiple_choice", label: "Multiple Choice" },
  { value: "subjective", label: "Subjective" },
  { value: "random", label: "Random" },
  { value: "wrong_answer_review", label: "Wrong-Answer Review" },
] as const;

export const VocabularyScreen: React.FC<VocabularyScreenProps> = ({
  client,
  dataDir = "",
  platform,
}) => {
  const [decks, setDecks] = useState<VocabularyDeckDto[]>([]);
  const [selectedDeckId, setSelectedDeckId] = useState<string>("");
  const [words, setWords] = useState<VocabularyWordWithStatusDto[]>([]);
  const [stats, setStats] = useState<DailyLearningStatsDto | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [newDeckName, setNewDeckName] = useState("");
  const [newWord, setNewWord] = useState("");
  const [newMeaning, setNewMeaning] = useState("");
  const [bulkLines, setBulkLines] = useState("");
  const [csvPath, setCsvPath] = useState(() => joinDataPath(dataDir, "deck.csv", platform));
  const [csvDirty, setCsvDirty] = useState(false);
  const [backupPath, setBackupPath] = useState(() =>
    joinDataPath(dataDir, "vocab_backup.json", platform),
  );
  const [backupDirty, setBackupDirty] = useState(false);
  const [studyMode, setStudyMode] = useState<string>("multiple_choice");
  const [quiz, setQuiz] = useState<QuizQuestionDto[]>([]);
  const [quizIndex, setQuizIndex] = useState(0);
  const [subjectiveInput, setSubjectiveInput] = useState("");
  const [quizFeedback, setQuizFeedback] = useState<string | null>(null);
  const [pendingDeleteDeck, setPendingDeleteDeck] = useState<VocabularyDeckDto | null>(null);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const loadDecksAndStats = useCallback(async () => {
    setError(null);
    try {
      const [d, s] = await Promise.all([client.vocabListDecks(), client.vocabDailyStats()]);
      setDecks(d);
      setStats(s);
      if (!selectedDeckId && d.length > 0) {
        setSelectedDeckId(d[0].id);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [client, selectedDeckId]);

  const loadWords = useCallback(async () => {
    if (!selectedDeckId) {
      setWords([]);
      return;
    }
    try {
      setWords(await client.vocabListWords(selectedDeckId, searchQuery || undefined));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [client, selectedDeckId, searchQuery]);

  useEffect(() => {
    if (dataDir) {
      if (!csvDirty) setCsvPath(joinDataPath(dataDir, "deck.csv", platform));
      if (!backupDirty) setBackupPath(joinDataPath(dataDir, "vocab_backup.json", platform));
    }
  }, [dataDir, platform, csvDirty, backupDirty]);

  useEffect(() => {
    void loadDecksAndStats();
  }, [loadDecksAndStats]);

  useEffect(() => {
    void loadWords();
  }, [loadWords]);

  const activeQuestion = quiz[quizIndex] ?? null;

  const submitAnswer = async (opts: { user_answer?: string; memorized?: boolean }) => {
    if (!activeQuestion) return;
    try {
      const res = await client.vocabSubmitAnswer({
        vocabulary_id: activeQuestion.vocabulary_id,
        mode: activeQuestion.mode,
        ...opts,
      });
      setQuizFeedback(
        res.is_correct
          ? `Correct! Status: ${res.schedule.status} (streak ${res.schedule.streak}, next in ${res.schedule.interval_days}d)`
          : `Incorrect. Expected: ${res.expected_meaning} (status reset to ${res.schedule.status})`,
      );
      setSubjectiveInput("");
      setQuizIndex((idx) => idx + 1);
      await loadDecksAndStats();
      await loadWords();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <div className="atlas-col" style={{ gap: 14 }}>
      <div className="atlas-row" style={{ justifyContent: "space-between" }}>
        <h2 style={{ margin: 0 }}>English Vocabulary &amp; SRS</h2>
        {stats && (
          <div className="atlas-row">
            <span className="atlas-badge atlas-badge-accent">
              Studied today: {stats.words_studied}
            </span>
            <span className="atlas-badge atlas-badge-success">
              Accuracy: {Math.round(stats.accuracy_rate * 100)}%
            </span>
            <span className="atlas-badge atlas-badge-warning">
              Streak: {stats.consecutive_days} days
            </span>
          </div>
        )}
      </div>

      {error && (
        <div className="atlas-banner-error" role="alert">
          {error}
        </div>
      )}
      {statusMsg && <div className="atlas-badge atlas-badge-success">{statusMsg}</div>}

      {/* Decks bar */}
      <section className="atlas-card atlas-row" aria-label="Vocabulary decks">
        <select
          className="atlas-select"
          aria-label="Active vocabulary deck"
          value={selectedDeckId}
          onChange={(e) => setSelectedDeckId(e.target.value)}
        >
          {decks.map((d) => (
            <option key={d.id} value={d.id}>
              {d.name} ({d.word_count} words · {d.due_count} due)
            </option>
          ))}
        </select>
        <input
          className="atlas-input"
          aria-label="New deck name"
          placeholder="New deck name..."
          value={newDeckName}
          onChange={(e) => setNewDeckName(e.target.value)}
        />
        <button
          type="button"
          className="atlas-btn atlas-btn-primary"
          onClick={async () => {
            if (!newDeckName.trim()) return;
            const created = await client.vocabCreateDeck(newDeckName.trim());
            setNewDeckName("");
            setSelectedDeckId(created.id);
            await loadDecksAndStats();
          }}
        >
          + Deck
        </button>
        {selectedDeckId && (
          <button
            type="button"
            className="atlas-btn atlas-btn-danger"
            onClick={() => {
              const found = decks.find((d) => d.id === selectedDeckId) ?? null;
              setPendingDeleteDeck(found);
            }}
          >
            Delete Deck
          </button>
        )}
      </section>

      <div className="atlas-grid-2">
        {/* Word List + Direct / Bulk / CSV Import */}
        <section className="atlas-card atlas-col" aria-label="Words and registration">
          <h3 style={{ margin: 0 }}>Words</h3>
          <div className="atlas-row">
            <input
              className="atlas-input"
              aria-label="Search words or meanings"
              placeholder="Search English word or Korean meaning..."
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
            />
          </div>
          <div className="atlas-row">
            <input
              className="atlas-input"
              aria-label="English word"
              placeholder="Word (e.g. resilient)"
              value={newWord}
              onChange={(e) => setNewWord(e.target.value)}
            />
            <input
              className="atlas-input"
              aria-label="Korean meaning"
              placeholder="Meaning (e.g. 회복력 있는)"
              value={newMeaning}
              onChange={(e) => setNewMeaning(e.target.value)}
            />
            <button
              type="button"
              className="atlas-btn atlas-btn-primary"
              disabled={!selectedDeckId}
              onClick={async () => {
                if (!selectedDeckId || !newWord.trim() || !newMeaning.trim()) return;
                await client.vocabAddWord({
                  deck_id: selectedDeckId,
                  word: newWord.trim(),
                  meaning: newMeaning.trim(),
                });
                setNewWord("");
                setNewMeaning("");
                await loadDecksAndStats();
                await loadWords();
              }}
            >
              Add
            </button>
          </div>

          <textarea
            className="atlas-textarea"
            aria-label="Bulk vocabulary lines"
            placeholder="Bulk import lines (word - meaning)"
            value={bulkLines}
            onChange={(e) => setBulkLines(e.target.value)}
          />
          <button
            type="button"
            className="atlas-btn"
            disabled={!selectedDeckId || !bulkLines.trim()}
            onClick={async () => {
              const rep = await client.vocabImportBulk(selectedDeckId, bulkLines);
              setBulkLines("");
              setStatusMsg(
                `Bulk import: ${rep.imported_count} added, ${rep.duplicate_words.length} duplicates, ${rep.invalid_rows.length} invalid.`,
              );
              await loadDecksAndStats();
              await loadWords();
            }}
          >
            Import Bulk Lines
          </button>

          <table className="atlas-table">
            <thead>
              <tr>
                <th>Word</th>
                <th>Meaning</th>
                <th>SRS</th>
                <th>Audio</th>
              </tr>
            </thead>
            <tbody>
              {words.map((w) => (
                <tr key={w.id}>
                  <td>
                    <strong>{w.word}</strong>
                  </td>
                  <td>{w.meaning}</td>
                  <td>
                    <span className="atlas-badge">
                      {w.status} (s:{w.streak})
                    </span>
                  </td>
                  <td>
                    <button
                      type="button"
                      className="atlas-btn"
                      onClick={async () => {
                        const res = await client.vocabPronounceOffline(w.word);
                        setStatusMsg(`Offline pronunciation (${res.backend}): ${w.word}`);
                      }}
                    >
                      Speak
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </section>

        {/* Interactive Study Session (all 5 modes) + CSV/JSON Backup */}
        <section className="atlas-card atlas-col" aria-label="Study session">
          <h3 style={{ margin: 0 }}>Study Session</h3>
          <div className="atlas-row">
            <select
              className="atlas-select"
              aria-label="Study mode"
              value={studyMode}
              onChange={(e) => setStudyMode(e.target.value)}
            >
              {STUDY_MODES.map((m) => (
                <option key={m.value} value={m.value}>
                  {m.label}
                </option>
              ))}
            </select>
            <button
              type="button"
              className="atlas-btn atlas-btn-primary"
              disabled={!selectedDeckId}
              onClick={async () => {
                const q = await client.vocabBuildQuiz(selectedDeckId, studyMode, 10);
                setQuiz(q);
                setQuizIndex(0);
                setQuizFeedback(null);
              }}
            >
              Start Session
            </button>
          </div>

          {quizFeedback && <div className="atlas-badge atlas-badge-accent">{quizFeedback}</div>}

          {activeQuestion ? (
            <div className="atlas-card atlas-col">
              <div className="atlas-muted">
                Question {quizIndex + 1} / {quiz.length} · Mode: {activeQuestion.mode}
              </div>
              <div style={{ fontSize: 22, fontWeight: 700 }}>{activeQuestion.prompt_word}</div>
              {activeQuestion.mode === "multiple_choice" ? (
                <div className="atlas-col">
                  {activeQuestion.choices.map((choice) => (
                    <button
                      key={choice}
                      type="button"
                      className="atlas-btn"
                      onClick={() => void submitAnswer({ user_answer: choice })}
                    >
                      {choice}
                    </button>
                  ))}
                </div>
              ) : activeQuestion.mode === "flashcard" ? (
                <div className="atlas-row">
                  <button
                    type="button"
                    className="atlas-btn atlas-btn-primary"
                    onClick={() => void submitAnswer({ memorized: true })}
                  >
                    Memorized ({activeQuestion.expected_meaning})
                  </button>
                  <button
                    type="button"
                    className="atlas-btn atlas-btn-danger"
                    onClick={() => void submitAnswer({ memorized: false })}
                  >
                    Need Review
                  </button>
                </div>
              ) : (
                <div className="atlas-row">
                  <input
                    className="atlas-input"
                    aria-label="Type Korean meaning"
                    placeholder="Enter meaning..."
                    value={subjectiveInput}
                    onChange={(e) => setSubjectiveInput(e.target.value)}
                  />
                  <button
                    type="button"
                    className="atlas-btn atlas-btn-primary"
                    onClick={() => void submitAnswer({ user_answer: subjectiveInput })}
                  >
                    Submit
                  </button>
                </div>
              )}
            </div>
          ) : (
            <p className="atlas-muted">Start a study session to practice with SRS tracking.</p>
          )}

          <hr style={{ border: "none", borderTop: "1px solid var(--border-subtle)" }} />
          <div className="atlas-col">
            <strong>CSV &amp; JSON Backup</strong>
            <div className="atlas-row">
              <input
                className="atlas-input"
                style={{ flex: 1 }}
                aria-label="CSV file path"
                value={csvPath}
                onChange={(e) => {
                  setCsvDirty(true);
                  setCsvPath(e.target.value);
                }}
              />
              <button
                type="button"
                className="atlas-btn"
                disabled={!selectedDeckId}
                onClick={async () => {
                  const res = await client.vocabExportCsv(selectedDeckId, csvPath);
                  setStatusMsg(`Exported ${res.exported_count} words to ${res.path}.`);
                }}
              >
                Export CSV
              </button>
              <button
                type="button"
                className="atlas-btn"
                disabled={!selectedDeckId}
                onClick={async () => {
                  const rep = await client.vocabImportCsv(selectedDeckId, csvPath);
                  setStatusMsg(`CSV import: ${rep.imported_count} added.`);
                  await loadWords();
                }}
              >
                Import CSV
              </button>
            </div>
            <div className="atlas-row">
              <input
                className="atlas-input"
                style={{ flex: 1 }}
                aria-label="Vocabulary JSON backup path"
                value={backupPath}
                onChange={(e) => {
                  setBackupDirty(true);
                  setBackupPath(e.target.value);
                }}
              />
              <button
                type="button"
                className="atlas-btn"
                onClick={async () => {
                  const res = await client.vocabBackup(backupPath);
                  setStatusMsg(`Backed up ${res.decks_exported} decks (${res.words_exported} words).`);
                }}
              >
                Backup JSON
              </button>
              <button
                type="button"
                className="atlas-btn"
                onClick={async () => {
                  const res = await client.vocabRestore(backupPath, false);
                  setStatusMsg(`Restored ${res.decks_created} decks (${res.words_imported} words).`);
                  await loadDecksAndStats();
                }}
              >
                Restore JSON
              </button>
            </div>
          </div>
        </section>
      </div>

      <ConsentDialog
        open={pendingDeleteDeck !== null}
        title="Delete Vocabulary Deck"
        description={`Delete deck "${pendingDeleteDeck?.name ?? ""}" and all of its words?`}
        actionLabel="Confirm Delete Deck"
        onCancel={() => setPendingDeleteDeck(null)}
        onConfirm={async () => {
          if (!pendingDeleteDeck) return;
          await client.vocabDeleteDeck(pendingDeleteDeck.id, true);
          setPendingDeleteDeck(null);
          setSelectedDeckId("");
          await loadDecksAndStats();
        }}
      />
    </div>
  );
};
