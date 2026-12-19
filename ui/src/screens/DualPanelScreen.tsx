import React, { useCallback, useEffect, useState } from "react";
import type { AtlasClient } from "../api/atlasClient";
import type { DirectoryListingDto, DualPanelStateDto } from "../api/types";

export interface DualPanelScreenProps {
  client: AtlasClient;
}

export const DualPanelScreen: React.FC<DualPanelScreenProps> = ({ client }) => {
  const [state, setState] = useState<DualPanelStateDto | null>(null);
  const [leftListing, setLeftListing] = useState<DirectoryListingDto | null>(null);
  const [rightListing, setRightListing] = useState<DirectoryListingDto | null>(null);
  const [conflictPolicy, setConflictPolicy] = useState<"rename" | "overwrite" | "skip">("rename");
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    setError(null);
    try {
      const s = await client.dualPanelGetState();
      setState(s);
      const leftPath = s.left_tabs[s.left_active_index]?.path;
      const rightPath = s.right_tabs[s.right_active_index]?.path;
      if (leftPath) setLeftListing(await client.filesListDir({ path: leftPath }));
      if (rightPath) setRightListing(await client.filesListDir({ path: rightPath }));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [client]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const handleTransfer = async (
    sourcePath: string,
    side: "left" | "right",
    operation: "copy" | "move",
  ) => {
    setError(null);
    try {
      const res = await client.dualPanelTransfer({
        source_path: sourcePath,
        source_side: side,
        operation,
        conflict_policy: conflictPolicy,
      });
      setStatusMsg(
        res.skipped
          ? `Skipped existing target: ${res.destination_path}`
          : `${operation === "copy" ? "Copied" : "Moved"} to ${res.destination_path}`,
      );
      await refresh();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const renderPane = (side: "left" | "right", listing: DirectoryListingDto | null) => {
    if (!state) return null;
    const tabs = side === "left" ? state.left_tabs : state.right_tabs;
    const activeIdx = side === "left" ? state.left_active_index : state.right_active_index;
    const activeTab = tabs[activeIdx];

    return (
      <section className="atlas-card atlas-col" aria-label={`${side} panel`}>
        <div className="atlas-row" style={{ justifyContent: "space-between" }}>
          <strong>{side === "left" ? "Left Pane" : "Right Pane"}</strong>
          <button
            type="button"
            className="atlas-btn"
            onClick={async () => {
              if (!activeTab) return;
              await client.dualPanelOpenTab(side, activeTab.path);
              await refresh();
            }}
          >
            + Tab
          </button>
        </div>

        <div className="atlas-row" role="tablist">
          {tabs.map((tab, idx) => (
            <div key={tab.id} className="atlas-row" style={{ gap: 2 }}>
              <button
                type="button"
                role="tab"
                aria-selected={idx === activeIdx}
                className={`atlas-btn ${idx === activeIdx ? "atlas-btn-primary" : ""}`}
                onClick={async () => {
                  await client.dualPanelSetActive(side, idx);
                  await refresh();
                }}
              >
                {tab.title}
              </button>
              {tabs.length > 1 && (
                <button
                  type="button"
                  className="atlas-btn"
                  aria-label={`Close tab ${tab.title}`}
                  onClick={async () => {
                    await client.dualPanelCloseTab(side, idx);
                    await refresh();
                  }}
                >
                  ×
                </button>
              )}
            </div>
          ))}
        </div>

        <div className="atlas-mono atlas-muted">{activeTab?.path ?? ""}</div>

        {listing?.parent_path && (
          <button
            type="button"
            className="atlas-btn"
            onClick={async () => {
              await client.dualPanelNavigate(side, listing.parent_path!);
              await refresh();
            }}
          >
            .. (Parent)
          </button>
        )}

        <table className="atlas-table">
          <thead>
            <tr>
              <th>Entry</th>
              <th>Transfer to {side === "left" ? "Right" : "Left"}</th>
            </tr>
          </thead>
          <tbody>
            {(listing?.entries ?? []).map((entry) => (
              <tr key={entry.path}>
                <td>
                  {entry.is_dir ? (
                    <button
                      type="button"
                      className="atlas-btn"
                      onClick={async () => {
                        await client.dualPanelNavigate(side, entry.path);
                        await refresh();
                      }}
                    >
                      [Dir] {entry.name}
                    </button>
                  ) : (
                    <span>{entry.name}</span>
                  )}
                </td>
                <td className="atlas-row">
                  <button
                    type="button"
                    className="atlas-btn"
                    onClick={() => void handleTransfer(entry.path, side, "copy")}
                  >
                    Copy
                  </button>
                  <button
                    type="button"
                    className="atlas-btn"
                    onClick={() => void handleTransfer(entry.path, side, "move")}
                  >
                    Move
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </section>
    );
  };

  return (
    <div className="atlas-col" style={{ gap: 14 }}>
      <div className="atlas-row" style={{ justifyContent: "space-between" }}>
        <h2 style={{ margin: 0 }}>Dual Panel File Manager (Desktop)</h2>
        <label className="atlas-row">
          <span className="atlas-muted">Conflict policy:</span>
          <select
            className="atlas-select"
            aria-label="Conflict policy"
            value={conflictPolicy}
            onChange={(e) => setConflictPolicy(e.target.value as typeof conflictPolicy)}
          >
            <option value="rename">Rename</option>
            <option value="skip">Skip</option>
            <option value="overwrite">Overwrite</option>
          </select>
        </label>
      </div>

      {error && (
        <div className="atlas-banner-error" role="alert">
          {error}
        </div>
      )}
      {statusMsg && <div className="atlas-badge atlas-badge-success">{statusMsg}</div>}

      <div className="atlas-grid-2">
        {renderPane("left", leftListing)}
        {renderPane("right", rightListing)}
      </div>
    </div>
  );
};
