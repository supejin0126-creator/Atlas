import React, { useCallback, useEffect, useRef, useState } from "react";
import type { AtlasClient } from "../api/atlasClient";
import type { GraphNodeDto, GraphSnapshotDto } from "../api/types";
import {
  clampZoom,
  DEFAULT_MAX_RENDER_NODES,
  hitTestNode,
  worldToScreen,
  type CanvasCamera,
} from "../utils/graphCanvas";

export interface KnowledgeGraphScreenProps {
  client: AtlasClient;
}

export const KnowledgeGraphScreen: React.FC<KnowledgeGraphScreenProps> = ({ client }) => {
  const [snapshot, setSnapshot] = useState<GraphSnapshotDto | null>(null);
  const [query, setQuery] = useState("");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [camera, setCamera] = useState<CanvasCamera>({ panX: 0, panY: 0, zoom: 1.0 });
  const [newNodeLabel, setNewNodeLabel] = useState("");
  const [edgeTargetId, setEdgeTargetId] = useState("");
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const dragRef = useRef<{ x: number; y: number } | null>(null);

  const loadGraph = useCallback(async () => {
    setError(null);
    try {
      const snap = await client.graphGetSnapshot({
        query: query || undefined,
        max_nodes: DEFAULT_MAX_RENDER_NODES,
      });
      setSnapshot(snap);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [client, query]);

  useEffect(() => {
    void loadGraph();
  }, [loadGraph]);

  // Render 2D interactive canvas
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || !snapshot) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const width = canvas.width;
    const height = canvas.height;
    ctx.clearRect(0, 0, width, height);

    const posMap = new Map<string, GraphNodeDto>();
    for (const node of snapshot.nodes) {
      posMap.set(node.id, node);
    }

    // Draw edges (distinguish manual vs auto)
    for (const edge of snapshot.edges) {
      const src = posMap.get(edge.source_id);
      const dst = posMap.get(edge.target_id);
      if (!src || !dst) continue;
      const p1 = worldToScreen({ x: src.x, y: src.y }, camera, width, height);
      const p2 = worldToScreen({ x: dst.x, y: dst.y }, camera, width, height);
      ctx.beginPath();
      ctx.moveTo(p1.x, p1.y);
      ctx.lineTo(p2.x, p2.y);
      ctx.strokeStyle = edge.provenance === "manual" ? "#2563eb" : "#94a3b8";
      ctx.lineWidth = edge.provenance === "manual" ? 2.2 : 1.2;
      ctx.stroke();
    }

    // Draw nodes
    for (const node of snapshot.nodes) {
      const p = worldToScreen({ x: node.x, y: node.y }, camera, width, height);
      ctx.beginPath();
      ctx.arc(p.x, p.y, node.id === selectedId ? 10 : 7, 0, Math.PI * 2);
      ctx.fillStyle = node.id === selectedId ? "#2563eb" : "#475569";
      ctx.fill();
      ctx.fillStyle = "#64748b";
      ctx.font = "12px sans-serif";
      ctx.fillText(node.label, p.x + 11, p.y + 4);
    }
  }, [snapshot, camera, selectedId]);

  const selectedNode = snapshot?.nodes.find((n) => n.id === selectedId) ?? null;
  const incidentEdges = (snapshot?.edges ?? []).filter(
    (e) => e.source_id === selectedId || e.target_id === selectedId,
  );

  return (
    <div className="atlas-col" style={{ gap: 14 }}>
      <div className="atlas-row" style={{ justifyContent: "space-between" }}>
        <div>
          <h2 style={{ margin: 0 }}>2D Knowledge Graph</h2>
          {snapshot && (
            <span className="atlas-muted">
              {snapshot.nodes.length}/{snapshot.total_nodes} nodes · {snapshot.edges.length} edges
              {snapshot.truncated ? " (progressive cap active)" : ""}
            </span>
          )}
        </div>
        <div className="atlas-row">
          <button
            type="button"
            className="atlas-btn"
            onClick={async () => {
              const res = await client.graphRecomputeAutoLinks();
              setStatusMsg(
                `Auto-links recomputed (+${res.added_edges}/-${res.removed_edges}, ${res.manual_edges_preserved} manual preserved)`,
              );
              await loadGraph();
            }}
          >
            Recompute Auto-Links
          </button>
          <button
            type="button"
            className="atlas-btn"
            onClick={async () => {
              const snap = await client.graphComputeLayout({ width: 900, height: 500, iterations: 60 });
              setSnapshot(snap);
              setStatusMsg("2D force layout recomputed.");
            }}
          >
            Run 2D Layout
          </button>
          <button
            type="button"
            className="atlas-btn atlas-btn-primary"
            onClick={async () => {
              if (!snapshot) return;
              const res = await client.graphSaveLayout(
                snapshot.nodes.map((n) => ({ node_id: n.id, x: n.x, y: n.y, pinned: n.pinned })),
              );
              setStatusMsg(`Saved layout for ${res.saved_count} nodes.`);
            }}
          >
            Save Layout
          </button>
        </div>
      </div>

      {error && (
        <div className="atlas-banner-error" role="alert">
          {error}
        </div>
      )}
      {statusMsg && <div className="atlas-badge atlas-badge-success">{statusMsg}</div>}

      <div className="atlas-card atlas-row">
        <input
          className="atlas-input"
          aria-label="Filter graph nodes"
          placeholder="Search nodes..."
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        <input
          className="atlas-input"
          aria-label="New node label"
          placeholder="New note node title..."
          value={newNodeLabel}
          onChange={(e) => setNewNodeLabel(e.target.value)}
        />
        <button
          type="button"
          className="atlas-btn"
          onClick={async () => {
            if (!newNodeLabel.trim()) return;
            await client.graphCreateNode("note", newNodeLabel.trim());
            setNewNodeLabel("");
            await loadGraph();
          }}
        >
          + Node
        </button>
        <button
          type="button"
          className="atlas-btn"
          onClick={() => setCamera((c) => ({ ...c, zoom: clampZoom(c.zoom * 1.2) }))}
        >
          Zoom +
        </button>
        <button
          type="button"
          className="atlas-btn"
          onClick={() => setCamera((c) => ({ ...c, zoom: clampZoom(c.zoom / 1.2) }))}
        >
          Zoom -
        </button>
        <button
          type="button"
          className="atlas-btn"
          onClick={() => setCamera({ panX: 0, panY: 0, zoom: 1.0 })}
        >
          Reset View
        </button>
      </div>

      <canvas
        ref={canvasRef}
        width={960}
        height={460}
        className="atlas-canvas"
        aria-label="Interactive 2D knowledge graph canvas"
        onPointerDown={(e) => {
          const rect = e.currentTarget.getBoundingClientRect();
          const sx = ((e.clientX - rect.left) / rect.width) * e.currentTarget.width;
          const sy = ((e.clientY - rect.top) / rect.height) * e.currentTarget.height;
          if (snapshot) {
            const hit = hitTestNode(
              { x: sx, y: sy },
              snapshot.nodes.map((n) => ({ node_id: n.id, x: n.x, y: n.y })),
              camera,
              e.currentTarget.width,
              e.currentTarget.height,
            );
            if (hit) {
              setSelectedId(hit);
              return;
            }
          }
          dragRef.current = { x: e.clientX, y: e.clientY };
        }}
        onPointerMove={(e) => {
          if (!dragRef.current) return;
          const dx = (e.clientX - dragRef.current.x) / camera.zoom;
          const dy = (e.clientY - dragRef.current.y) / camera.zoom;
          dragRef.current = { x: e.clientX, y: e.clientY };
          setCamera((c) => ({ ...c, panX: c.panX + dx, panY: c.panY + dy }));
        }}
        onPointerUp={() => {
          dragRef.current = null;
        }}
        onWheel={(e) => {
          e.preventDefault();
          const factor = e.deltaY < 0 ? 1.1 : 0.9;
          setCamera((c) => ({ ...c, zoom: clampZoom(c.zoom * factor) }));
        }}
      />

      {selectedNode && (
        <section className="atlas-card atlas-col" aria-label="Selected graph node details">
          <div className="atlas-row" style={{ justifyContent: "space-between" }}>
            <div>
              <strong>{selectedNode.label}</strong>{" "}
              <span className="atlas-badge">{selectedNode.kind}</span>
            </div>
            <div className="atlas-row">
              <select
                className="atlas-select"
                aria-label="Target node for manual edge"
                value={edgeTargetId}
                onChange={(e) => setEdgeTargetId(e.target.value)}
              >
                <option value="">Link to node...</option>
                {(snapshot?.nodes ?? [])
                  .filter((n) => n.id !== selectedNode.id)
                  .map((n) => (
                    <option key={n.id} value={n.id}>
                      {n.label}
                    </option>
                  ))}
              </select>
              <button
                type="button"
                className="atlas-btn atlas-btn-primary"
                disabled={!edgeTargetId}
                onClick={async () => {
                  if (!edgeTargetId) return;
                  await client.graphAddManualEdge(selectedNode.id, edgeTargetId, "user_defined");
                  setEdgeTargetId("");
                  setStatusMsg("Added protected manual edge.");
                  await loadGraph();
                }}
              >
                Add Manual Edge
              </button>
            </div>
          </div>

          <div className="atlas-col">
            {incidentEdges.map((edge) => (
              <div key={edge.id} className="atlas-row">
                <span
                  className={`atlas-badge ${
                    edge.provenance === "manual" ? "atlas-badge-accent" : ""
                  }`}
                >
                  {edge.provenance === "manual" ? "Manual (Protected)" : `Auto (${edge.rule ?? "rule"})`}
                </span>
                <span className="atlas-mono">
                  {edge.source_id} → {edge.target_id} ({edge.kind})
                </span>
              </div>
            ))}
          </div>
        </section>
      )}
    </div>
  );
};
