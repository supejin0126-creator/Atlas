import React, { useCallback, useEffect, useState } from "react";
import type { AtlasClient } from "../api/atlasClient";
import type { SettingsDto } from "../api/types";
import { ConsentDialog } from "../components/ConsentDialog";
import { joinDataPath } from "../utils/paths";
import type { PlatformKind, ThemeMode, UiLayoutMode } from "../utils/platform";

export interface SettingsScreenProps {
  client: AtlasClient;
  dataDir?: string;
  platform?: PlatformKind;
  onThemeChange: (theme: ThemeMode) => void;
  onLayoutChange: (layout: UiLayoutMode) => void;
}

export const SettingsScreen: React.FC<SettingsScreenProps> = ({
  client,
  dataDir = "",
  platform,
  onThemeChange,
  onLayoutChange,
}) => {
  const [settings, setSettings] = useState<SettingsDto | null>(null);
  const [dbBackupPath, setDbBackupPath] = useState(() =>
    joinDataPath(dataDir, "atlas_backup.db", platform),
  );
  const [dbBackupDirty, setDbBackupDirty] = useState(false);
  const [confirmRestore, setConfirmRestore] = useState(false);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setError(null);
    try {
      setSettings(await client.settingsGet());
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [client]);

  useEffect(() => {
    if (!dbBackupDirty && dataDir) {
      setDbBackupPath(joinDataPath(dataDir, "atlas_backup.db", platform));
    }
  }, [dataDir, platform, dbBackupDirty]);

  useEffect(() => {
    void load();
  }, [load]);

  if (!settings) {
    return <p className="atlas-muted">Loading settings...</p>;
  }

  return (
    <div className="atlas-col" style={{ gap: 14 }}>
      <h2 style={{ margin: 0 }}>Settings &amp; Local Data Safety</h2>
      {error && (
        <div className="atlas-banner-error" role="alert">
          {error}
        </div>
      )}
      {statusMsg && <div className="atlas-badge atlas-badge-success">{statusMsg}</div>}

      <div className="atlas-grid-2">
        <section className="atlas-card atlas-col" aria-label="Appearance and layout">
          <h3 style={{ margin: 0 }}>Appearance &amp; Platform Layout</h3>
          <label className="atlas-row">
            <span>Theme</span>
            <select
              className="atlas-select"
              aria-label="Theme selector"
              value={settings.theme}
              onChange={async (e) => {
                setError(null);
                try {
                  const next = e.target.value as ThemeMode;
                  const updated = await client.settingsUpdate({ theme: next });
                  setSettings(updated);
                  onThemeChange(updated.theme);
                } catch (err) {
                  setError(err instanceof Error ? err.message : String(err));
                }
              }}
            >
              <option value="light">Light</option>
              <option value="dark">Dark</option>
            </select>
          </label>
          <label className="atlas-row">
            <span>Layout Mode ({settings.platform})</span>
            <select
              className="atlas-select"
              aria-label="Layout mode selector"
              value={settings.layout_mode}
              disabled={!settings.dual_panel_supported}
              onChange={async (e) => {
                setError(null);
                try {
                  const next = e.target.value as UiLayoutMode;
                  const updated = await client.settingsUpdate({ layout_mode: next });
                  setSettings(updated);
                  onLayoutChange(updated.layout_mode);
                } catch (err) {
                  setError(err instanceof Error ? err.message : String(err));
                }
              }}
            >
              <option value="desktop_explorer">Desktop Explorer</option>
              {settings.dual_panel_supported && (
                <option value="desktop_dual_panel">Desktop Dual Panel</option>
              )}
              <option value="mobile_single_panel">Mobile Single Panel</option>
            </select>
          </label>
          <div className="atlas-muted">
            Indexing limits: max {settings.max_concurrency} workers · {settings.max_file_size_mb} MB
            max file size
          </div>
        </section>

        <section className="atlas-card atlas-col" aria-label="SQLite database health">
          <h3 style={{ margin: 0 }}>SQLite Database Health &amp; Backup</h3>
          <div className="atlas-row">
            <span
              className={`atlas-badge ${
                settings.db_health.integrity_ok ? "atlas-badge-success" : "atlas-badge-danger"
              }`}
            >
              Integrity: {settings.db_health.integrity_ok ? "OK" : "FAILED"}
            </span>
            <span className="atlas-badge">Schema v{settings.db_health.schema_version}</span>
          </div>
          <div className="atlas-mono atlas-muted">{settings.db_health.db_path}</div>
          <div className="atlas-row">
            <input
              className="atlas-input"
              style={{ flex: 1 }}
              aria-label="Database backup file path"
              value={dbBackupPath}
              onChange={(e) => {
                setDbBackupDirty(true);
                setDbBackupPath(e.target.value);
              }}
            />
            <button
              type="button"
              className="atlas-btn"
              onClick={async () => {
                setError(null);
                try {
                  const res = await client.settingsDbIntegrity();
                  setStatusMsg(
                    `Integrity check: ${res.integrity_ok ? "OK" : "FAILED"} (v${res.schema_version})`,
                  );
                } catch (err) {
                  setError(err instanceof Error ? err.message : String(err));
                }
              }}
            >
              Check Integrity
            </button>
            <button
              type="button"
              className="atlas-btn"
              onClick={async () => {
                setError(null);
                try {
                  const res = await client.settingsDbBackup(dbBackupPath);
                  setStatusMsg(`Database backed up to ${res.path}.`);
                } catch (err) {
                  setError(err instanceof Error ? err.message : String(err));
                }
              }}
            >
              Backup DB
            </button>
            <button
              type="button"
              className="atlas-btn atlas-btn-danger"
              onClick={() => setConfirmRestore(true)}
            >
              Restore DB
            </button>
          </div>
        </section>
      </div>

      <div className="atlas-grid-2">
        <section className="atlas-card atlas-col" aria-label="Extensions">
          <h3 style={{ margin: 0 }}>Extensions</h3>
          {settings.extensions.length === 0 ? (
            <p className="atlas-muted">No third-party extensions installed.</p>
          ) : (
            settings.extensions.map((ext) => (
              <div key={ext.id} className="atlas-row" style={{ justifyContent: "space-between" }}>
                <span>
                  {ext.name} <span className="atlas-mono">v{ext.version}</span>
                </span>
                <span className="atlas-badge">{ext.enabled ? "Enabled" : "Disabled"}</span>
              </div>
            ))
          )}
        </section>

        <section className="atlas-card atlas-col" aria-label="Future capabilities">
          <h3 style={{ margin: 0 }}>Future Horizons (Disabled in v0.1.0)</h3>
          <div>
            <strong>Local AI:</strong>{" "}
            <span className="atlas-badge">{settings.ai_enabled ? "Enabled" : "Disabled"}</span>
            <p className="atlas-muted" style={{ margin: "4px 0" }}>
              {settings.ai_status.message}
            </p>
          </div>
          <div>
            <strong>Multi-Device Sync:</strong>{" "}
            <span className="atlas-badge">
              {settings.sync_status.implemented ? "Active" : "Not Implemented (Local-First)"}
            </span>
            <p className="atlas-muted" style={{ margin: "4px 0" }}>
              {settings.sync_status.message}
            </p>
          </div>
        </section>
      </div>

      <ConsentDialog
        open={confirmRestore}
        title="Confirm Database Restore"
        description={`Restore Atlas SQLite database from "${dbBackupPath}"? Current database state will be replaced safely with rollback protection.`}
        actionLabel="Confirm Restore"
        onCancel={() => setConfirmRestore(false)}
        onConfirm={async () => {
          setError(null);
          try {
            const res = await client.settingsDbRestore(dbBackupPath, true);
            setConfirmRestore(false);
            setStatusMsg(
              res.restored
                ? `Database restored (integrity: ${res.integrity_ok ? "OK" : "FAILED"}).`
                : "Restore did not complete.",
            );
            await load();
          } catch (err) {
            setConfirmRestore(false);
            setError(err instanceof Error ? err.message : String(err));
          }
        }}
      />
    </div>
  );
};
