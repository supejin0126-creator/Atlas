import React, { useEffect, useState } from "react";
import type { AtlasClient } from "../api/atlasClient";
import type { HomeSummaryDto } from "../api/types";
import type { ScreenId } from "../utils/platform";

export interface HomeScreenProps {
  client: AtlasClient;
  onNavigate: (screen: ScreenId) => void;
}

export const HomeScreen: React.FC<HomeScreenProps> = ({ client, onNavigate }) => {
  const [summary, setSummary] = useState<HomeSummaryDto | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    client
      .getHomeSummary()
      .then((res) => {
        if (active) setSummary(res);
      })
      .catch((err: unknown) => {
        if (active) setError(err instanceof Error ? err.message : String(err));
      });
    return () => {
      active = false;
    };
  }, [client]);

  if (error) {
    return (
      <div className="atlas-banner-error" role="alert">
        Failed to load Home summary: {error}
      </div>
    );
  }

  if (!summary) {
    return <p className="atlas-muted">Loading Atlas workspace...</p>;
  }

  const { stats, today_vocab, indexing_progress } = summary;

  return (
    <div className="atlas-col" style={{ gap: 16 }}>
      <div className="atlas-row" style={{ justifyContent: "space-between" }}>
        <div>
          <h2 style={{ margin: 0 }}>Atlas Workspace</h2>
          <p className="atlas-muted" style={{ margin: "2px 0 0" }}>
            Local-First v{summary.app_info.version} · Platform: {summary.app_info.platform} · AI:{" "}
            {summary.app_info.ai_enabled ? "Enabled" : "Disabled (Offline Core)"}
          </p>
        </div>
        <div className="atlas-row">
          <button type="button" className="atlas-btn" onClick={() => onNavigate("files")}>
            Open Files
          </button>
          <button type="button" className="atlas-btn" onClick={() => onNavigate("search")}>
            Search
          </button>
          <button
            type="button"
            className="atlas-btn atlas-btn-primary"
            onClick={() => onNavigate("vocabulary")}
          >
            Study Vocabulary ({stats.due_words_count} due)
          </button>
        </div>
      </div>

      <div className="atlas-grid-4">
        <div className="atlas-card">
          <div className="atlas-muted">Indexed Files</div>
          <div style={{ fontSize: 22, fontWeight: 700 }}>{stats.total_files}</div>
        </div>
        <div className="atlas-card">
          <div className="atlas-muted">Knowledge Graph</div>
          <div style={{ fontSize: 22, fontWeight: 700 }}>
            {stats.total_nodes} nodes · {stats.total_edges} edges
          </div>
        </div>
        <div className="atlas-card">
          <div className="atlas-muted">Soundboard</div>
          <div style={{ fontSize: 22, fontWeight: 700 }}>{stats.total_sounds} clips</div>
        </div>
        <div className="atlas-card">
          <div className="atlas-muted">Vocabulary Today</div>
          <div style={{ fontSize: 22, fontWeight: 700 }}>
            {today_vocab.words_studied} studied · {today_vocab.consecutive_days}d streak
          </div>
        </div>
      </div>

      <div className="atlas-grid-2">
        <section className="atlas-card atlas-col" aria-label="Favorites">
          <h3 style={{ margin: 0 }}>Favorites</h3>
          {summary.favorites.length === 0 ? (
            <p className="atlas-muted">No bookmarked folders yet.</p>
          ) : (
            <ul style={{ margin: 0, paddingLeft: 18 }}>
              {summary.favorites.map((fav) => (
                <li key={fav.path}>
                  <strong>{fav.label}</strong> <span className="atlas-mono">{fav.path}</span>
                </li>
              ))}
            </ul>
          )}
        </section>

        <section className="atlas-card atlas-col" aria-label="Module Health">
          <h3 style={{ margin: 0 }}>Module Health &amp; Indexer</h3>
          <div className="atlas-row">
            {summary.modules.map((m) => (
              <span
                key={m.id}
                className={`atlas-badge ${
                  m.health === "running" ? "atlas-badge-success" : "atlas-badge-warning"
                }`}
              >
                {m.name}: {m.health}
              </span>
            ))}
          </div>
          <p className="atlas-muted" style={{ margin: 0 }}>
            Indexer: <strong>{indexing_progress.state}</strong> ({indexing_progress.processed}/
            {indexing_progress.discovered} processed, {indexing_progress.failed} failed)
          </p>
        </section>
      </div>
    </div>
  );
};
