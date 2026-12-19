import React, { useState } from "react";
import type { AtlasClient } from "../api/atlasClient";
import type { SearchResponseDto } from "../api/types";

export interface SearchScreenProps {
  client: AtlasClient;
}

const ALL_TARGETS = [
  "file_name",
  "file_path",
  "extension",
  "file_size",
  "modified_date",
  "document_text",
  "note",
  "graph_node",
  "tag",
  "collection",
  "vocabulary",
] as const;

export const SearchScreen: React.FC<SearchScreenProps> = ({ client }) => {
  const [query, setQuery] = useState("");
  const [selectedTargets, setSelectedTargets] = useState<string[]>([]);
  const [extensionsInput, setExtensionsInput] = useState("");
  const [sortBy, setSortBy] = useState<
    "relevance" | "modified_desc" | "modified_asc" | "size_desc" | "size_asc" | "name_asc"
  >("relevance");
  const [response, setResponse] = useState<SearchResponseDto | null>(null);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const runSearch = async () => {
    setError(null);
    try {
      const extensions = extensionsInput
        .split(",")
        .map((s) => s.trim().replace(/^\./, "").toLowerCase())
        .filter(Boolean);
      const res = await client.searchQuery({
        query,
        targets: selectedTargets.length > 0 ? selectedTargets : undefined,
        extensions: extensions.length > 0 ? extensions : undefined,
        sort_by: sortBy,
        limit: 50,
        offset: 0,
      });
      setResponse(res);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const toggleTarget = (target: string) => {
    setSelectedTargets((prev) =>
      prev.includes(target) ? prev.filter((t) => t !== target) : [...prev, target],
    );
  };

  return (
    <div className="atlas-col" style={{ gap: 14 }}>
      <div className="atlas-row" style={{ justifyContent: "space-between" }}>
        <h2 style={{ margin: 0 }}>Unified Local Search</h2>
        <button
          type="button"
          className="atlas-btn"
          onClick={async () => {
            setError(null);
            try {
              const res = await client.searchRebuildIndex();
              setStatusMsg(
                `Rebuilt search index: ${res.indexed_documents} documents in ${res.elapsed_ms} ms.`,
              );
            } catch (err) {
              setError(err instanceof Error ? err.message : String(err));
            }
          }}
        >
          Rebuild Search Index
        </button>
      </div>

      {error && (
        <div className="atlas-banner-error" role="alert">
          {error}
        </div>
      )}
      {statusMsg && <div className="atlas-badge atlas-badge-success">{statusMsg}</div>}

      <div className="atlas-card atlas-col">
        <div className="atlas-row">
          <input
            className="atlas-input"
            style={{ flex: 1 }}
            aria-label="Search query"
            placeholder='Search files, notes, Korean/English vocabulary... (e.g. "local first" ext:md)'
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") void runSearch();
            }}
          />
          <input
            className="atlas-input"
            aria-label="Extensions filter"
            placeholder="ext: md, rs"
            value={extensionsInput}
            onChange={(e) => setExtensionsInput(e.target.value)}
          />
          <select
            className="atlas-select"
            aria-label="Sort results"
            value={sortBy}
            onChange={(e) => setSortBy(e.target.value as typeof sortBy)}
          >
            <option value="relevance">Relevance</option>
            <option value="modified_desc">Newest</option>
            <option value="modified_asc">Oldest</option>
            <option value="size_desc">Largest</option>
            <option value="size_asc">Smallest</option>
            <option value="name_asc">Title A–Z</option>
          </select>
          <button
            type="button"
            className="atlas-btn atlas-btn-primary"
            onClick={() => void runSearch()}
          >
            Search
          </button>
        </div>

        <div className="atlas-row" aria-label="Search target filters">
          {ALL_TARGETS.map((target) => {
            const active = selectedTargets.includes(target);
            return (
              <button
                key={target}
                type="button"
                className={`atlas-btn ${active ? "atlas-btn-primary" : ""}`}
                onClick={() => toggleTarget(target)}
              >
                {target}
              </button>
            );
          })}
        </div>
      </div>

      {response && (
        <section className="atlas-card atlas-col" aria-label="Search results">
          <div className="atlas-muted">
            {response.total_hits} hits in {response.elapsed_ms} ms
          </div>
          {response.hits.length === 0 ? (
            <p className="atlas-muted">No matching local items.</p>
          ) : (
            response.hits.map((hit) => (
              <article
                key={hit.id}
                style={{
                  borderBottom: "1px solid var(--border-subtle)",
                  paddingBottom: 10,
                }}
              >
                <div className="atlas-row">
                  <strong>{hit.title}</strong>
                  <span className="atlas-badge atlas-badge-accent">{hit.target}</span>
                  {hit.extension && <span className="atlas-badge">.{hit.extension}</span>}
                </div>
                {hit.subtitle && <div className="atlas-muted">{hit.subtitle}</div>}
                {hit.snippet && <p style={{ margin: "4px 0 0" }}>{hit.snippet}</p>}
              </article>
            ))
          )}
        </section>
      )}
    </div>
  );
};
