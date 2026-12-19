import { describe, expect, it } from "vitest";
import { AtlasApiError, AtlasClient } from "../src/api/atlasClient";
import {
  clampZoom,
  hitTestNode,
  screenToWorld,
  visibleWorldBounds,
  worldToScreen,
} from "../src/utils/graphCanvas";
import { joinDataPath } from "../src/utils/paths";
import {
  isDualPanelAllowed,
  resolveEffectiveLayout,
  sanitizeActiveScreen,
  visibleNavItems,
} from "../src/utils/platform";

describe("Default data_dir path derivation", () => {
  it("joins filenames using OS-appropriate separators without hardcoded roots", () => {
    expect(joinDataPath("C:\\Users\\alice\\Atlas", "atlas_backup.db", "windows")).toBe(
      "C:\\Users\\alice\\Atlas\\atlas_backup.db",
    );
    expect(joinDataPath("C:\\Users\\alice\\Atlas\\", "deck.csv", "windows")).toBe(
      "C:\\Users\\alice\\Atlas\\deck.csv",
    );
    expect(joinDataPath("/home/alice/.local/share/atlas/", "soundboard_manifest.json", "linux")).toBe(
      "/home/alice/.local/share/atlas/soundboard_manifest.json",
    );
    expect(joinDataPath("/data/user/0/app.atlas/files", "vocab_backup.json", "android")).toBe(
      "/data/user/0/app.atlas/files/vocab_backup.json",
    );
    expect(joinDataPath("", "deck.csv", "windows")).toBe("deck.csv");
    expect(joinDataPath(null, "/deck.csv")).toBe("deck.csv");
  });
});

describe("Atlas platform layout rules (spec.md 7.2 & 13.4)", () => {
  it("hides Dual Panel and enforces mobile_single_panel on Android and mobile viewports", () => {
    expect(isDualPanelAllowed("android", 1440)).toBe(false);
    expect(resolveEffectiveLayout("android", "desktop_dual_panel", 1440)).toBe(
      "mobile_single_panel",
    );
    expect(sanitizeActiveScreen("dual_panel", "android", 1440)).toBe("files");
    expect(visibleNavItems("android", 1440).some((i) => i.id === "dual_panel")).toBe(false);

    // Narrow mobile viewport on desktop OS also enforces single-panel
    expect(isDualPanelAllowed("windows", 600)).toBe(false);
    expect(sanitizeActiveScreen("dual_panel", "windows", 600)).toBe("files");

    // Wide desktop viewport exposes Dual Panel (all 10 screens)
    expect(isDualPanelAllowed("windows", 1280)).toBe(true);
    expect(isDualPanelAllowed("linux", 1280)).toBe(true);
    expect(visibleNavItems("windows", 1280)).toHaveLength(10);
  });
});

describe("Knowledge Graph 2D canvas math", () => {
  it("round-trips world/screen coordinates, clamps zoom, and hit-tests nodes", () => {
    const camera = { panX: 25, panY: -15, zoom: 1.5 };
    const screen = worldToScreen({ x: 40, y: -20 }, camera, 800, 600);
    const back = screenToWorld(screen, camera, 800, 600);
    expect(back.x).toBeCloseTo(40, 6);
    expect(back.y).toBeCloseTo(-20, 6);

    expect(clampZoom(0)).toBe(1.0);
    expect(clampZoom(Number.NaN)).toBe(1.0);
    expect(clampZoom(Number.POSITIVE_INFINITY)).toBe(1.0);
    expect(clampZoom(10)).toBe(4.0);
    expect(clampZoom(0.05)).toBe(0.2);

    const hit = hitTestNode(
      screen,
      [{ node_id: "n1", x: 40, y: -20 }],
      camera,
      800,
      600,
    );
    expect(hit).toBe("n1");
    expect(
      hitTestNode({ x: 0, y: 0 }, [{ node_id: "n1", x: 40, y: -20 }], camera, 800, 600),
    ).toBeNull();

    const bounds = visibleWorldBounds(camera, 800, 600);
    expect(bounds.min_x).toBeLessThan(bounds.max_x);
    expect(bounds.min_y).toBeLessThan(bounds.max_y);
    expect(bounds.zoom).toBe(1.5);
  });
});

describe("Explicit consent gating across destructive operations", () => {
  it("rejects unconfirmed destructive IPC requests with consent_required", async () => {
    const client = AtlasClient.forLocalPreview("windows");
    const assertConsentRejected = async (promise: Promise<unknown>) => {
      try {
        await promise;
        expect.unreachable("expected AtlasApiError(consent_required)");
      } catch (err) {
        expect(err).toBeInstanceOf(AtlasApiError);
        expect((err as AtlasApiError).code).toBe("consent_required");
      }
    };

    await assertConsentRejected(client.filesDelete("/atlas/workspace/notes.txt", true, false));
    await assertConsentRejected(client.graphDeleteNode("node-1", false));
    await assertConsentRejected(client.collectionsDelete("col-1", false));
    await assertConsentRejected(client.tagsDelete("tag-1", false));
    await assertConsentRejected(client.soundboardDelete("snd-1", false));
    await assertConsentRejected(client.vocabDeleteDeck("deck-1", false));
    await assertConsentRejected(client.vocabDeleteWord("word-1", false));
    await assertConsentRejected(client.settingsDbRestore("/atlas/data/backup.db", false));
  });
});

describe("AtlasClient typed IPC contract across all 10 screens", () => {
  it("covers Home, Files, DualPanel, Graph, Search, Collections, Soundboard, Vocabulary (5 modes + bulk), Indexing, and Settings", async () => {
    const client = AtlasClient.forLocalPreview("windows");

    // 1. Home
    const home = await client.getHomeSummary();
    expect(home.app_info.ai_enabled).toBe(false);
    expect(home.app_info.sync_status.implemented).toBe(false);
    expect(home.modules.length).toBeGreaterThanOrEqual(7);

    // 2. Files + empty initial root resolution + confirmed delete
    const defaultDir = await client.filesListDir({ path: "" });
    expect(defaultDir.current_path).toBe("/atlas/workspace");
    expect(defaultDir.entries.length).toBeGreaterThan(0);
    const delOk = await client.filesDelete("/atlas/workspace/notes.txt", true, true);
    expect(delOk.deleted).toBe(true);

    // 3. Dual Panel
    const dp = await client.dualPanelOpenTab("left", "/atlas/workspace/docs");
    expect(dp.left_tabs.length).toBe(2);

    // 4. Graph
    const edge = await client.graphAddManualEdge("node-1", "node-2", "user_defined");
    expect(edge.provenance).toBe("manual");
    const recomputed = await client.graphRecomputeAutoLinks();
    expect(recomputed.manual_edges_preserved).toBeGreaterThanOrEqual(1);

    // 5. Search (Korean vocabulary + files)
    const searchRes = await client.searchQuery({ query: "회복력" });
    expect(searchRes.hits.some((h) => h.target === "vocabulary")).toBe(true);

    // 6. Collections & Tags
    const col = await client.collectionsCreate("Phase 9 Test");
    expect(col.name).toBe("Phase 9 Test");
    const tag = await client.tagsCreate("release");
    expect(tag.name).toBe("release");

    // 7. Soundboard
    const sb = await client.soundboardList();
    expect(sb.sounds.length).toBeGreaterThan(0);
    const played = await client.soundboardPlay(sb.sounds[0].id);
    expect(played.active_tracks).toHaveLength(1);
    const stopped = await client.soundboardStopAll();
    expect(stopped.active_tracks).toHaveLength(0);

    // 8. Vocabulary (bulk import, update, all 5 study modes, SRS, offline pronunciation)
    const decks = await client.vocabListDecks();
    const bulkReport = await client.vocabImportBulk(
      decks[0].id,
      "concise - 간결한\ninvalid_row_only\n",
    );
    expect(bulkReport.imported_count).toBe(1);
    expect(bulkReport.invalid_rows).toEqual([2]);

    for (const mode of [
      "flashcard",
      "multiple_choice",
      "subjective",
      "random",
      "wrong_answer_review",
    ]) {
      const qs = await client.vocabBuildQuiz(decks[0].id, mode, 5);
      expect(qs.length).toBeGreaterThan(0);
    }

    const quiz = await client.vocabBuildQuiz(decks[0].id, "multiple_choice", 5);
    const graded = await client.vocabSubmitAnswer({
      vocabulary_id: quiz[0].vocabulary_id,
      mode: "multiple_choice",
      user_answer: quiz[0].expected_meaning,
    });
    expect(graded.is_correct).toBe(true);
    const updatedWord = await client.vocabUpdateWord({
      id: quiz[0].vocabulary_id,
      deck_id: decks[0].id,
      word: quiz[0].prompt_word,
      meaning: quiz[0].expected_meaning,
    });
    expect(updatedWord.word).toBe(quiz[0].prompt_word);
    const pron = await client.vocabPronounceOffline("resilient");
    expect(pron.spoken).toBe(true);

    // 9. Indexing
    const idxRunning = await client.indexingStart();
    expect(idxRunning.state).toBe("running");
    const verified = await client.indexingVerify();
    expect(verified.checked_files).toBeGreaterThanOrEqual(0);

    // 10. Settings
    const updatedSettings = await client.settingsUpdate({ theme: "dark" });
    expect(updatedSettings.theme).toBe("dark");
    expect(updatedSettings.ai_enabled).toBe(false);
    const dbCheck = await client.settingsDbIntegrity();
    expect(dbCheck.integrity_ok).toBe(true);
  });

  it("rejects Dual Panel on Android runtime adapter", async () => {
    const androidClient = AtlasClient.forLocalPreview("android");
    const info = await androidClient.getAppInfo();
    expect(info.dual_panel_supported).toBe(false);
    expect(info.layout_mode).toBe("mobile_single_panel");
    await expect(androidClient.dualPanelGetState()).rejects.toBeInstanceOf(AtlasApiError);
  });
});
