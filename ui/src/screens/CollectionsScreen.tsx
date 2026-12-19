import React, { useCallback, useEffect, useState } from "react";
import type { AtlasClient } from "../api/atlasClient";
import type { CollectionDto, CollectionItemDto, TagDto } from "../api/types";
import { ConsentDialog } from "../components/ConsentDialog";

export interface CollectionsScreenProps {
  client: AtlasClient;
}

export const CollectionsScreen: React.FC<CollectionsScreenProps> = ({ client }) => {
  const [collections, setCollections] = useState<CollectionDto[]>([]);
  const [tags, setTags] = useState<TagDto[]>([]);
  const [selectedCol, setSelectedCol] = useState<CollectionDto | null>(null);
  const [items, setItems] = useState<CollectionItemDto[]>([]);
  const [colName, setColName] = useState("");
  const [colDesc, setColDesc] = useState("");
  const [tagName, setTagName] = useState("");
  const [newItemId, setNewItemId] = useState("");
  const [pendingDelete, setPendingDelete] = useState<{
    kind: "collection" | "tag";
    id: string;
    name: string;
  } | null>(null);
  const [error, setError] = useState<string | null>(null);

  const loadAll = useCallback(async () => {
    setError(null);
    try {
      const res = await client.collectionsList();
      setCollections(res.collections);
      setTags(res.tags);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [client]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const selectCollection = async (col: CollectionDto) => {
    setSelectedCol(col);
    try {
      setItems(await client.collectionsListItems(col.id));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <div className="atlas-col" style={{ gap: 14 }}>
      <h2 style={{ margin: 0 }}>Collections &amp; Tags</h2>
      {error && (
        <div className="atlas-banner-error" role="alert">
          {error}
        </div>
      )}

      <div className="atlas-grid-2">
        <section className="atlas-card atlas-col" aria-label="Collections">
          <h3 style={{ margin: 0 }}>Collections</h3>
          <div className="atlas-row">
            <input
              className="atlas-input"
              aria-label="New collection name"
              placeholder="Collection name"
              value={colName}
              onChange={(e) => setColName(e.target.value)}
            />
            <input
              className="atlas-input"
              aria-label="Collection description"
              placeholder="Description (optional)"
              value={colDesc}
              onChange={(e) => setColDesc(e.target.value)}
            />
            <button
              type="button"
              className="atlas-btn atlas-btn-primary"
              onClick={async () => {
                if (!colName.trim()) return;
                await client.collectionsCreate(colName.trim(), colDesc.trim() || undefined);
                setColName("");
                setColDesc("");
                await loadAll();
              }}
            >
              Create
            </button>
          </div>

          {collections.map((col) => (
            <div
              key={col.id}
              className="atlas-row"
              style={{
                justifyContent: "space-between",
                padding: "8px 0",
                borderBottom: "1px solid var(--border-subtle)",
              }}
            >
              <button
                type="button"
                className="atlas-btn"
                onClick={() => void selectCollection(col)}
              >
                {col.name} ({col.item_count})
              </button>
              <button
                type="button"
                className="atlas-btn atlas-btn-danger"
                onClick={() =>
                  setPendingDelete({ kind: "collection", id: col.id, name: col.name })
                }
              >
                Delete
              </button>
            </div>
          ))}

          {selectedCol && (
            <div className="atlas-col" style={{ marginTop: 8 }}>
              <strong>Items in {selectedCol.name}</strong>
              <div className="atlas-row">
                <input
                  className="atlas-input"
                  aria-label="Node ID to add to collection"
                  placeholder="Node ID..."
                  value={newItemId}
                  onChange={(e) => setNewItemId(e.target.value)}
                />
                <button
                  type="button"
                  className="atlas-btn"
                  onClick={async () => {
                    if (!newItemId.trim()) return;
                    await client.collectionsAddItem(selectedCol.id, newItemId.trim(), "node");
                    setNewItemId("");
                    setItems(await client.collectionsListItems(selectedCol.id));
                    await loadAll();
                  }}
                >
                  Add Item
                </button>
              </div>
              {items.map((item) => (
                <div
                  key={item.item_id}
                  className="atlas-row"
                  style={{ justifyContent: "space-between" }}
                >
                  <span>
                    {item.label} <span className="atlas-badge">{item.item_kind}</span>
                  </span>
                  <button
                    type="button"
                    className="atlas-btn"
                    onClick={async () => {
                      await client.collectionsRemoveItem(selectedCol.id, item.item_id);
                      setItems(await client.collectionsListItems(selectedCol.id));
                      await loadAll();
                    }}
                  >
                    Remove
                  </button>
                </div>
              ))}
            </div>
          )}
        </section>

        <section className="atlas-card atlas-col" aria-label="Tags">
          <h3 style={{ margin: 0 }}>Tags</h3>
          <div className="atlas-row">
            <input
              className="atlas-input"
              aria-label="New tag name"
              placeholder="Tag name"
              value={tagName}
              onChange={(e) => setTagName(e.target.value)}
            />
            <button
              type="button"
              className="atlas-btn atlas-btn-primary"
              onClick={async () => {
                if (!tagName.trim()) return;
                await client.tagsCreate(tagName.trim());
                setTagName("");
                await loadAll();
              }}
            >
              + Tag
            </button>
          </div>
          <div className="atlas-row">
            {tags.map((tag) => (
              <span key={tag.id} className="atlas-badge atlas-badge-accent">
                #{tag.name}
                <button
                  type="button"
                  aria-label={`Delete tag ${tag.name}`}
                  style={{
                    border: "none",
                    background: "transparent",
                    color: "inherit",
                    cursor: "pointer",
                    marginLeft: 6,
                  }}
                  onClick={() => setPendingDelete({ kind: "tag", id: tag.id, name: tag.name })}
                >
                  ×
                </button>
              </span>
            ))}
          </div>
        </section>
      </div>

      <ConsentDialog
        open={pendingDelete !== null}
        title={`Delete ${pendingDelete?.kind ?? ""}`}
        description={`Permanently delete "${pendingDelete?.name ?? ""}"?`}
        actionLabel="Confirm Delete"
        onCancel={() => setPendingDelete(null)}
        onConfirm={async () => {
          if (!pendingDelete) return;
          if (pendingDelete.kind === "collection") {
            await client.collectionsDelete(pendingDelete.id, true);
            if (selectedCol?.id === pendingDelete.id) {
              setSelectedCol(null);
              setItems([]);
            }
          } else {
            await client.tagsDelete(pendingDelete.id, true);
          }
          setPendingDelete(null);
          await loadAll();
        }}
      />
    </div>
  );
};
