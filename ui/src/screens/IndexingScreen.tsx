import React, { useCallback, useEffect, useState } from "react";
import type { AtlasClient } from "../api/atlasClient";
import type { IndexingProgressDto, IndexingVerifyDto } from "../api/types";

export interface IndexingScreenProps {
  client: AtlasClient;
}

export const IndexingScreen: React.FC<IndexingScreenProps> = ({ client }) => {
  const [status, setStatus] = useState<IndexingProgressDto | null>(null);
  const [verifyRes, setVerifyRes] = useState<IndexingVerifyDto | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setError(null);
    try {
      setStatus(await client.indexingGetStatus());
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [client]);

  useEffect(() => {
    void load();
  }, [load]);

  const pct =
    status && status.discovered > 0
      ? Math.min(100, Math.round((status.processed / status.discovered) * 100))
      : 0;

  return (
    <div className="atlas-col" style={{ gap: 14 }}>
      <h2 style={{ margin: 0 }}>Indexing Monitor</h2>
      {error && (
        <div className="atlas-banner-error" role="alert">
          {error}
        </div>
      )}

      {status && (
        <section className="atlas-card atlas-col" aria-label="Indexing job status">
          <div className="atlas-row" style={{ justifyContent: "space-between" }}>
            <div className="atlas-row">
              <strong>State: {status.state}</strong>
              <span
                className={`atlas-badge ${
                  status.watcher_active ? "atlas-badge-success" : "atlas-badge-warning"
                }`}
              >
                Watcher: {status.watcher_active ? "Active" : "Inactive"}
              </span>
            </div>
            <div className="atlas-row">
              <button
                type="button"
                className="atlas-btn atlas-btn-primary"
                onClick={async () => setStatus(await client.indexingStart())}
              >
                Start
              </button>
              <button
                type="button"
                className="atlas-btn"
                onClick={async () => setStatus(await client.indexingPause())}
              >
                Pause
              </button>
              <button
                type="button"
                className="atlas-btn"
                onClick={async () => setStatus(await client.indexingResume())}
              >
                Resume
              </button>
              <button
                type="button"
                className="atlas-btn atlas-btn-danger"
                onClick={async () => setStatus(await client.indexingCancel())}
              >
                Cancel
              </button>
              <button
                type="button"
                className="atlas-btn"
                onClick={async () => {
                  setVerifyRes(await client.indexingVerify());
                  await load();
                }}
              >
                Verify Index State
              </button>
            </div>
          </div>

          <div
            className="atlas-progress-track"
            role="progressbar"
            aria-valuenow={pct}
            aria-valuemin={0}
            aria-valuemax={100}
          >
            <div className="atlas-progress-fill" style={{ width: `${pct}%` }} />
          </div>

          <div className="atlas-grid-4">
            <div className="atlas-card">
              <div className="atlas-muted">Discovered</div>
              <strong>{status.discovered}</strong>
            </div>
            <div className="atlas-card">
              <div className="atlas-muted">Processed</div>
              <strong>{status.processed}</strong>
            </div>
            <div className="atlas-card">
              <div className="atlas-muted">Skipped</div>
              <strong>{status.skipped}</strong>
            </div>
            <div className="atlas-card">
              <div className="atlas-muted">Failed (Isolated)</div>
              <strong>{status.failed}</strong>
            </div>
          </div>

          <div className="atlas-mono atlas-muted">Roots: {status.roots.join(", ")}</div>
        </section>
      )}

      {verifyRes && (
        <section className="atlas-card" aria-label="Index verification result">
          Verified {verifyRes.checked_files} files · Missing removed: {verifyRes.missing_removed} ·
          Stale reindexed: {verifyRes.stale_reindexed}
        </section>
      )}
    </div>
  );
};
