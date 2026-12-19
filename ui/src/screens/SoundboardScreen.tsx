import React, { useCallback, useEffect, useState } from "react";
import type { AtlasClient } from "../api/atlasClient";
import type { SoundboardListDto, SoundItemDto } from "../api/types";
import { ConsentDialog } from "../components/ConsentDialog";
import { joinDataPath } from "../utils/paths";
import type { PlatformKind } from "../utils/platform";

export interface SoundboardScreenProps {
  client: AtlasClient;
  dataDir?: string;
  platform?: PlatformKind;
}

export const SoundboardScreen: React.FC<SoundboardScreenProps> = ({
  client,
  dataDir = "",
  platform,
}) => {
  const [data, setData] = useState<SoundboardListDto | null>(null);
  const [mp3Path, setMp3Path] = useState("");
  const [mp3Name, setMp3Name] = useState("");
  const [mp3Category, setMp3Category] = useState("custom");
  const [importMode, setImportMode] = useState<"reference_original" | "copy_to_library">(
    "reference_original",
  );
  const [shortcutInput, setShortcutInput] = useState("");
  const [backupPath, setBackupPath] = useState(() =>
    joinDataPath(dataDir, "soundboard_manifest.json", platform),
  );
  const [backupDirty, setBackupDirty] = useState(false);
  const [pendingDelete, setPendingDelete] = useState<SoundItemDto | null>(null);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setError(null);
    try {
      setData(await client.soundboardList());
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [client]);

  useEffect(() => {
    if (!backupDirty && dataDir) {
      setBackupPath(joinDataPath(dataDir, "soundboard_manifest.json", platform));
    }
  }, [dataDir, platform, backupDirty]);

  useEffect(() => {
    void load();
  }, [load]);

  const playback = data?.playback_state;

  return (
    <div className="atlas-col" style={{ gap: 14 }}>
      <div className="atlas-row" style={{ justifyContent: "space-between" }}>
        <h2 style={{ margin: 0 }}>Soundboard (Local MP3)</h2>
        <div className="atlas-row">
          <button
            type="button"
            className="atlas-btn"
            onClick={async () => {
              const nextMode = playback?.mode === "exclusive" ? "concurrent" : "exclusive";
              await client.soundboardSetMode(nextMode);
              await load();
            }}
          >
            Mode: {playback?.mode ?? "concurrent"}
          </button>
          <button
            type="button"
            className="atlas-btn atlas-btn-danger"
            onClick={async () => {
              await client.soundboardStopAll();
              await load();
            }}
          >
            Stop All ({playback?.active_tracks.length ?? 0})
          </button>
        </div>
      </div>

      {error && (
        <div className="atlas-banner-error" role="alert">
          {error}
        </div>
      )}
      {statusMsg && <div className="atlas-badge atlas-badge-success">{statusMsg}</div>}

      {/* Import custom MP3 */}
      <section className="atlas-card atlas-row" aria-label="Import MP3">
        <input
          className="atlas-input"
          style={{ flex: 1 }}
          aria-label="Local MP3 file path"
          placeholder="Local .mp3 file path..."
          value={mp3Path}
          onChange={(e) => setMp3Path(e.target.value)}
        />
        <input
          className="atlas-input"
          aria-label="Sound display name"
          placeholder="Name (optional)"
          value={mp3Name}
          onChange={(e) => setMp3Name(e.target.value)}
        />
        <input
          className="atlas-input"
          aria-label="Sound category"
          placeholder="Category"
          value={mp3Category}
          onChange={(e) => setMp3Category(e.target.value)}
        />
        <select
          className="atlas-select"
          aria-label="MP3 import mode"
          value={importMode}
          onChange={(e) => setImportMode(e.target.value as typeof importMode)}
        >
          <option value="reference_original">Reference Original</option>
          <option value="copy_to_library">Copy to Library</option>
        </select>
        <input
          className="atlas-input"
          aria-label="Shortcut"
          placeholder="Shortcut (e.g. Ctrl+2)"
          value={shortcutInput}
          onChange={(e) => setShortcutInput(e.target.value)}
        />
        <button
          type="button"
          className="atlas-btn atlas-btn-primary"
          onClick={async () => {
            if (!mp3Path.trim()) return;
            setError(null);
            try {
              await client.soundboardImportMp3({
                source_path: mp3Path.trim(),
                name: mp3Name.trim() || undefined,
                category: mp3Category.trim() || undefined,
                import_mode: importMode,
                shortcut: shortcutInput.trim() || undefined,
              });
              setMp3Path("");
              setMp3Name("");
              setShortcutInput("");
              setStatusMsg("Imported MP3 clip.");
              await load();
            } catch (err) {
              setError(err instanceof Error ? err.message : String(err));
            }
          }}
        >
          Import MP3
        </button>
      </section>

      {/* Sound Grid */}
      <div className="atlas-grid-3">
        {(data?.sounds ?? []).map((snd) => {
          const track = playback?.active_tracks.find((t) => t.sound_id === snd.id);
          return (
            <article key={snd.id} className="atlas-card atlas-col">
              <div className="atlas-row" style={{ justifyContent: "space-between" }}>
                <strong>{snd.name}</strong>
                {snd.is_broken ? (
                  <span className="atlas-badge atlas-badge-danger">Missing Source</span>
                ) : (
                  <span className="atlas-badge">{snd.category ?? "uncategorized"}</span>
                )}
              </div>
              <div className="atlas-muted">
                {snd.duration_ms !== null ? `${snd.duration_ms} ms` : "unknown duration"}
                {snd.shortcut ? ` · Shortcut: ${snd.shortcut}` : ""}
              </div>
              <div className="atlas-row">
                <button
                  type="button"
                  className="atlas-btn atlas-btn-primary"
                  disabled={snd.is_broken}
                  onClick={async () => {
                    await client.soundboardPlay(snd.id);
                    await load();
                  }}
                >
                  Play
                </button>
                <button
                  type="button"
                  className="atlas-btn"
                  disabled={!track}
                  onClick={async () => {
                    await client.soundboardPause(snd.id);
                    await load();
                  }}
                >
                  Pause
                </button>
                <button
                  type="button"
                  className="atlas-btn"
                  disabled={!track}
                  onClick={async () => {
                    await client.soundboardStop(snd.id);
                    await load();
                  }}
                >
                  Stop
                </button>
                <button
                  type="button"
                  className="atlas-btn atlas-btn-danger"
                  onClick={() => setPendingDelete(snd)}
                >
                  Delete
                </button>
              </div>
              <label className="atlas-row" style={{ fontSize: 12 }}>
                Vol: {Math.round(snd.volume * 100)}%
                <input
                  type="range"
                  min={0}
                  max={1}
                  step={0.05}
                  aria-label={`Volume for ${snd.name}`}
                  value={snd.volume}
                  onChange={async (e) => {
                    await client.soundboardSetVolume(snd.id, Number(e.target.value));
                    await load();
                  }}
                />
              </label>
              <label className="atlas-row" style={{ fontSize: 12 }}>
                <input
                  type="checkbox"
                  checked={snd.loop_enabled}
                  onChange={async (e) => {
                    await client.soundboardUpdate({ id: snd.id, loop_enabled: e.target.checked });
                    await load();
                  }}
                />
                Loop
              </label>
            </article>
          );
        })}
      </div>

      {/* Backup & Restore */}
      <section className="atlas-card atlas-row" aria-label="Soundboard backup">
        <input
          className="atlas-input"
          style={{ flex: 1 }}
          aria-label="Soundboard manifest path"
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
            const res = await client.soundboardBackup(backupPath);
            setStatusMsg(`Exported ${res.exported_count} sounds to ${res.path}.`);
          }}
        >
          Backup Manifest
        </button>
        <button
          type="button"
          className="atlas-btn"
          onClick={async () => {
            const res = await client.soundboardRestore(backupPath, false);
            setStatusMsg(
              `Restored ${res.imported_count} sounds (${res.skipped_count} skipped, ${res.broken_links.length} broken).`,
            );
            await load();
          }}
        >
          Restore Manifest
        </button>
      </section>

      <ConsentDialog
        open={pendingDelete !== null}
        title="Delete Soundboard Clip"
        description={`Remove "${pendingDelete?.name ?? ""}" from the library? Original referenced MP3 files are never deleted.`}
        actionLabel="Confirm Delete"
        onCancel={() => setPendingDelete(null)}
        onConfirm={async () => {
          if (!pendingDelete) return;
          await client.soundboardDelete(pendingDelete.id, true, true);
          setPendingDelete(null);
          await load();
        }}
      />
    </div>
  );
};
