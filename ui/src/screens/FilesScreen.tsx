import React, { useCallback, useEffect, useState } from "react";
import type { AtlasClient } from "../api/atlasClient";
import type {
  DirectoryListingDto,
  DuplicateGroupDto,
  FileItemDto,
  FilePreviewDto,
  FilePropertiesDto,
} from "../api/types";
import { ConsentDialog } from "../components/ConsentDialog";

export interface FilesScreenProps {
  client: AtlasClient;
  initialPath: string;
}

export const FilesScreen: React.FC<FilesScreenProps> = ({ client, initialPath }) => {
  const [currentPath, setCurrentPath] = useState(initialPath);
  const [listing, setListing] = useState<DirectoryListingDto | null>(null);
  const [sortBy, setSortBy] = useState<"name" | "size" | "modified_at" | "extension">("name");
  const [descending, setDescending] = useState(false);
  const [filterQuery, setFilterQuery] = useState("");
  const [includeHidden, setIncludeHidden] = useState(false);
  const [selected, setSelected] = useState<FileItemDto | null>(null);
  const [preview, setPreview] = useState<FilePreviewDto | null>(null);
  const [propsInfo, setPropsInfo] = useState<FilePropertiesDto | null>(null);
  const [duplicates, setDuplicates] = useState<DuplicateGroupDto[] | null>(null);
  const [newName, setNewName] = useState("");
  const [renameValue, setRenameValue] = useState("");
  const [pendingDelete, setPendingDelete] = useState<{ path: string; toTrash: boolean } | null>(
    null,
  );
  const [error, setError] = useState<string | null>(null);

  const loadDir = useCallback(
    async (path: string) => {
      setError(null);
      try {
        const res = await client.filesListDir({
          path,
          sort_by: sortBy,
          descending,
          filter_query: filterQuery || undefined,
          include_hidden: includeHidden,
        });
        setListing(res);
        setCurrentPath(res.current_path);
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      }
    },
    [client, sortBy, descending, filterQuery, includeHidden],
  );

  useEffect(() => {
    if (initialPath && currentPath === "") {
      setCurrentPath(initialPath);
    }
  }, [initialPath, currentPath]);

  useEffect(() => {
    void loadDir(currentPath);
  }, [loadDir, currentPath]);

  const handleSelect = async (entry: FileItemDto) => {
    setSelected(entry);
    setRenameValue(entry.name);
    setError(null);
    try {
      const p = await client.filesProperties(entry.path, !entry.is_dir);
      setPropsInfo(p);
      if (!entry.is_dir) {
        const pv = await client.filesPreview(entry.path);
        setPreview(pv);
      } else {
        setPreview(null);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleCreateDir = async () => {
    if (!newName.trim()) return;
    try {
      await client.filesCreateDir(currentPath, newName.trim());
      setNewName("");
      await loadDir(currentPath);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleCreateFile = async () => {
    if (!newName.trim()) return;
    try {
      await client.filesCreateFile(currentPath, newName.trim(), "");
      setNewName("");
      await loadDir(currentPath);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleRename = async () => {
    if (!selected || !renameValue.trim()) return;
    try {
      await client.filesRename(selected.path, renameValue.trim());
      setSelected(null);
      await loadDir(currentPath);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleConfirmDelete = async () => {
    if (!pendingDelete) return;
    try {
      await client.filesDelete(pendingDelete.path, pendingDelete.toTrash, true);
      setPendingDelete(null);
      setSelected(null);
      setPreview(null);
      setPropsInfo(null);
      await loadDir(currentPath);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <div className="atlas-col" style={{ gap: 14 }}>
      <div className="atlas-row" style={{ justifyContent: "space-between" }}>
        <h2 style={{ margin: 0 }}>Files Explorer</h2>
        <div className="atlas-row">
          <button
            type="button"
            className="atlas-btn"
            onClick={async () => {
              try {
                const groups = await client.filesFindDuplicates(currentPath);
                setDuplicates(groups);
              } catch (err) {
                setError(err instanceof Error ? err.message : String(err));
              }
            }}
          >
            Find Duplicates
          </button>
          <button
            type="button"
            className="atlas-btn"
            onClick={() => void loadDir(currentPath)}
          >
            Refresh
          </button>
        </div>
      </div>

      {error && (
        <div className="atlas-banner-error" role="alert">
          {error}
        </div>
      )}

      {/* Breadcrumbs */}
      <nav aria-label="Directory breadcrumbs" className="atlas-row atlas-card">
        {listing?.parent_path && (
          <button
            type="button"
            className="atlas-btn"
            onClick={() => void loadDir(listing.parent_path!)}
          >
            Up
          </button>
        )}
        {listing?.breadcrumbs.map((crumb) => (
          <button
            key={crumb.path}
            type="button"
            className="atlas-btn"
            onClick={() => void loadDir(crumb.path)}
          >
            {crumb.name}
          </button>
        ))}
      </nav>

      {/* Controls: filter, sort, create */}
      <div className="atlas-card atlas-row">
        <input
          className="atlas-input"
          aria-label="Filter files"
          placeholder="Filter by name..."
          value={filterQuery}
          onChange={(e) => setFilterQuery(e.target.value)}
        />
        <select
          className="atlas-select"
          aria-label="Sort field"
          value={sortBy}
          onChange={(e) => setSortBy(e.target.value as typeof sortBy)}
        >
          <option value="name">Name</option>
          <option value="size">Size</option>
          <option value="modified_at">Modified</option>
          <option value="extension">Extension</option>
        </select>
        <button
          type="button"
          className="atlas-btn"
          onClick={() => setDescending((d) => !d)}
        >
          {descending ? "Desc" : "Asc"}
        </button>
        <label className="atlas-row" style={{ fontSize: 13 }}>
          <input
            type="checkbox"
            checked={includeHidden}
            onChange={(e) => setIncludeHidden(e.target.checked)}
          />
          Hidden
        </label>
        <input
          className="atlas-input"
          aria-label="New file or folder name"
          placeholder="New item name..."
          value={newName}
          onChange={(e) => setNewName(e.target.value)}
        />
        <button type="button" className="atlas-btn" onClick={() => void handleCreateDir()}>
          + Folder
        </button>
        <button type="button" className="atlas-btn" onClick={() => void handleCreateFile()}>
          + File
        </button>
      </div>

      <div className="atlas-grid-2">
        {/* Directory table */}
        <section className="atlas-card" aria-label="Directory entries">
          <table className="atlas-table">
            <thead>
              <tr>
                <th>Name</th>
                <th>Size</th>
                <th>Actions</th>
              </tr>
            </thead>
            <tbody>
              {(listing?.entries ?? []).map((entry) => (
                <tr key={entry.path}>
                  <td>
                    <button
                      type="button"
                      className="atlas-btn"
                      onClick={() =>
                        entry.is_dir ? void loadDir(entry.path) : void handleSelect(entry)
                      }
                    >
                      {entry.is_dir ? "[Dir]" : "[File]"} {entry.name}
                    </button>
                  </td>
                  <td className="atlas-mono">{entry.is_dir ? "-" : `${entry.size_bytes} B`}</td>
                  <td className="atlas-row">
                    <button
                      type="button"
                      className="atlas-btn"
                      onClick={() => void handleSelect(entry)}
                    >
                      Inspect
                    </button>
                    <button
                      type="button"
                      className="atlas-btn"
                      onClick={async () => {
                        await client.filesToggleFavorite(entry.path, entry.name);
                        await loadDir(currentPath);
                      }}
                    >
                      {entry.is_favorite ? "Unstar" : "Star"}
                    </button>
                    <button
                      type="button"
                      className="atlas-btn atlas-btn-danger"
                      onClick={() => setPendingDelete({ path: entry.path, toTrash: true })}
                    >
                      Trash
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </section>

        {/* Inspector & Preview */}
        <section className="atlas-card atlas-col" aria-label="File details and preview">
          <h3 style={{ margin: 0 }}>Details &amp; Safe Preview</h3>
          {!selected ? (
            <p className="atlas-muted">Select a file or folder to inspect metadata and preview.</p>
          ) : (
            <>
              <div className="atlas-row">
                <input
                  className="atlas-input"
                  aria-label="Rename selected item"
                  value={renameValue}
                  onChange={(e) => setRenameValue(e.target.value)}
                />
                <button type="button" className="atlas-btn" onClick={() => void handleRename()}>
                  Rename
                </button>
              </div>
              {propsInfo && (
                <div className="atlas-mono" style={{ fontSize: 12 }}>
                  <div>Path: {propsInfo.path}</div>
                  <div>Size: {propsInfo.size_bytes} bytes</div>
                  {propsInfo.sha256 && <div>SHA-256: {propsInfo.sha256}</div>}
                </div>
              )}
              {preview && (
                <div className="atlas-col">
                  <div className="atlas-row">
                    <span className="atlas-badge atlas-badge-accent">{preview.kind}</span>
                    <span className="atlas-muted">{preview.mime_hint}</span>
                    {preview.truncated && (
                      <span className="atlas-badge atlas-badge-warning">Truncated</span>
                    )}
                  </div>
                  {preview.text_content !== null ? (
                    <pre
                      className="atlas-mono"
                      style={{
                        whiteSpace: "pre-wrap",
                        maxHeight: 240,
                        overflow: "auto",
                        background: "var(--bg-subtle)",
                        padding: 10,
                        borderRadius: 6,
                        margin: 0,
                      }}
                    >
                      {preview.text_content}
                    </pre>
                  ) : (
                    <p className="atlas-muted">Binary / metadata-only safe preview.</p>
                  )}
                </div>
              )}
            </>
          )}
        </section>
      </div>

      {duplicates !== null && (
        <section className="atlas-card" aria-label="Duplicate files">
          <h3 style={{ marginTop: 0 }}>Duplicate Scan Results ({duplicates.length} groups)</h3>
          {duplicates.length === 0 ? (
            <p className="atlas-muted">No duplicate files found under this folder.</p>
          ) : (
            duplicates.map((g) => (
              <div key={g.sha256} className="atlas-mono" style={{ marginBottom: 8 }}>
                <strong>{g.size_bytes} B</strong> ({g.sha256.slice(0, 12)}…): {g.paths.join(" | ")}
              </div>
            ))
          )}
        </section>
      )}

      <ConsentDialog
        open={pendingDelete !== null}
        title="Confirm File Deletion"
        description={`Move "${pendingDelete?.path ?? ""}" to Atlas managed trash? Explicit confirmation is required (spec.md 2.4).`}
        actionLabel="Confirm Trash"
        onCancel={() => setPendingDelete(null)}
        onConfirm={() => void handleConfirmDelete()}
      />
    </div>
  );
};
