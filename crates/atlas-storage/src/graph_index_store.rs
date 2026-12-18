//! SQLite implementations of [`MetadataStore`], [`ContentStore`], [`GraphStore`],
//! and [`IndexJobStore`] on [`SqliteStorage`].

use std::path::Path;

use async_trait::async_trait;
use chrono::Utc;
use rusqlite::{params, OptionalExtension, Row};

use atlas_core::{
    AtlasError, AtlasResult, CollectionId, EdgeId, FileId, IndexJobId, NodeId, TagId,
};

use crate::codec::{
    bool_to_sql, format_opt_timestamp, format_timestamp, i64_to_u64, map_sqlite_err, parse_id,
    parse_opt_id, parse_opt_timestamp, parse_timestamp, path_to_sql, sql_to_bool, sql_to_path,
    u64_to_i64, validate_index_job_status, validate_non_empty,
};
use crate::database::SqliteStorage;
use crate::entities::{
    CollectionRecord, EdgeRecord, FileRecord, IndexJobRecord, NodeRecord, TagRecord,
    UserSettingRecord,
};
use crate::traits::{ContentStore, GraphStore, IndexJobStore, MetadataStore};

const VALID_NODE_KINDS: &[&str] = &["file", "folder", "document", "note", "tag", "collection"];
const VALID_EDGE_KINDS: &[&str] = &[
    "related",
    "contains",
    "references",
    "parent_of",
    "child_of",
    "tagged_with",
    "user_defined",
];

fn validate_enum_slug(value: &str, allowed: &[&str], field: &str) -> AtlasResult<()> {
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(AtlasError::Validation(format!(
            "invalid {field} '{value}'; expected one of: {}",
            allowed.join(", ")
        )))
    }
}

fn decode_file_row(row: &Row<'_>) -> AtlasResult<FileRecord> {
    let id_raw: String = row.get(0).map_err(|e| map_sqlite_err("read files.id", e))?;
    let path_raw: String = row
        .get(1)
        .map_err(|e| map_sqlite_err("read files.path", e))?;
    let name: String = row
        .get(2)
        .map_err(|e| map_sqlite_err("read files.name", e))?;
    let extension: Option<String> = row
        .get(3)
        .map_err(|e| map_sqlite_err("read files.extension", e))?;
    let size_raw: i64 = row
        .get(4)
        .map_err(|e| map_sqlite_err("read files.size_bytes", e))?;
    let content_hash: Option<String> = row
        .get(5)
        .map_err(|e| map_sqlite_err("read files.content_hash", e))?;
    let modified_raw: Option<String> = row
        .get(6)
        .map_err(|e| map_sqlite_err("read files.modified_at", e))?;
    let indexed_raw: Option<String> = row
        .get(7)
        .map_err(|e| map_sqlite_err("read files.indexed_at", e))?;
    let missing_raw: i64 = row
        .get(8)
        .map_err(|e| map_sqlite_err("read files.is_missing", e))?;

    Ok(FileRecord {
        id: parse_id(&id_raw, "files.id")?,
        path: sql_to_path(path_raw, "files.path")?,
        name,
        extension,
        size_bytes: i64_to_u64(size_raw, "files.size_bytes")?,
        content_hash,
        modified_at: parse_opt_timestamp(modified_raw, "files.modified_at")?,
        indexed_at: parse_opt_timestamp(indexed_raw, "files.indexed_at")?,
        is_missing: sql_to_bool(missing_raw, "files.is_missing")?,
    })
}

fn decode_tag_row(row: &Row<'_>) -> AtlasResult<TagRecord> {
    let id_raw: String = row.get(0).map_err(|e| map_sqlite_err("read tags.id", e))?;
    let name: String = row
        .get(1)
        .map_err(|e| map_sqlite_err("read tags.name", e))?;
    let color: Option<String> = row
        .get(2)
        .map_err(|e| map_sqlite_err("read tags.color", e))?;
    let created_raw: String = row
        .get(3)
        .map_err(|e| map_sqlite_err("read tags.created_at", e))?;

    Ok(TagRecord {
        id: parse_id(&id_raw, "tags.id")?,
        name,
        color,
        created_at: parse_timestamp(&created_raw, "tags.created_at")?,
    })
}

fn decode_collection_row(row: &Row<'_>) -> AtlasResult<CollectionRecord> {
    let id_raw: String = row
        .get(0)
        .map_err(|e| map_sqlite_err("read collections.id", e))?;
    let name: String = row
        .get(1)
        .map_err(|e| map_sqlite_err("read collections.name", e))?;
    let description: Option<String> = row
        .get(2)
        .map_err(|e| map_sqlite_err("read collections.description", e))?;
    let created_raw: String = row
        .get(3)
        .map_err(|e| map_sqlite_err("read collections.created_at", e))?;

    Ok(CollectionRecord {
        id: parse_id(&id_raw, "collections.id")?,
        name,
        description,
        created_at: parse_timestamp(&created_raw, "collections.created_at")?,
    })
}

fn decode_setting_row(row: &Row<'_>) -> AtlasResult<UserSettingRecord> {
    let key: String = row
        .get(0)
        .map_err(|e| map_sqlite_err("read user_settings.key", e))?;
    let value_json: String = row
        .get(1)
        .map_err(|e| map_sqlite_err("read user_settings.value_json", e))?;
    let updated_raw: String = row
        .get(2)
        .map_err(|e| map_sqlite_err("read user_settings.updated_at", e))?;

    Ok(UserSettingRecord {
        key,
        value_json,
        updated_at: parse_timestamp(&updated_raw, "user_settings.updated_at")?,
    })
}

fn decode_node_row(row: &Row<'_>) -> AtlasResult<NodeRecord> {
    let id_raw: String = row.get(0).map_err(|e| map_sqlite_err("read nodes.id", e))?;
    let kind: String = row
        .get(1)
        .map_err(|e| map_sqlite_err("read nodes.kind", e))?;
    let title: String = row
        .get(2)
        .map_err(|e| map_sqlite_err("read nodes.title", e))?;
    let file_id_raw: Option<String> = row
        .get(3)
        .map_err(|e| map_sqlite_err("read nodes.file_id", e))?;
    let created_raw: String = row
        .get(4)
        .map_err(|e| map_sqlite_err("read nodes.created_at", e))?;
    let updated_raw: String = row
        .get(5)
        .map_err(|e| map_sqlite_err("read nodes.updated_at", e))?;

    Ok(NodeRecord {
        id: parse_id(&id_raw, "nodes.id")?,
        kind,
        title,
        file_id: parse_opt_id(file_id_raw, "nodes.file_id")?,
        created_at: parse_timestamp(&created_raw, "nodes.created_at")?,
        updated_at: parse_timestamp(&updated_raw, "nodes.updated_at")?,
    })
}

fn decode_edge_row(row: &Row<'_>) -> AtlasResult<EdgeRecord> {
    let id_raw: String = row.get(0).map_err(|e| map_sqlite_err("read edges.id", e))?;
    let source_raw: String = row
        .get(1)
        .map_err(|e| map_sqlite_err("read edges.source_node_id", e))?;
    let target_raw: String = row
        .get(2)
        .map_err(|e| map_sqlite_err("read edges.target_node_id", e))?;
    let kind: String = row
        .get(3)
        .map_err(|e| map_sqlite_err("read edges.kind", e))?;
    let is_manual_raw: i64 = row
        .get(4)
        .map_err(|e| map_sqlite_err("read edges.is_manual", e))?;
    let provenance: Option<String> = row
        .get(5)
        .map_err(|e| map_sqlite_err("read edges.provenance", e))?;
    let created_raw: String = row
        .get(6)
        .map_err(|e| map_sqlite_err("read edges.created_at", e))?;

    Ok(EdgeRecord {
        id: parse_id(&id_raw, "edges.id")?,
        source_node_id: parse_id(&source_raw, "edges.source_node_id")?,
        target_node_id: parse_id(&target_raw, "edges.target_node_id")?,
        kind,
        is_manual: sql_to_bool(is_manual_raw, "edges.is_manual")?,
        provenance,
        created_at: parse_timestamp(&created_raw, "edges.created_at")?,
    })
}

fn decode_index_job_row(row: &Row<'_>) -> AtlasResult<IndexJobRecord> {
    let id_raw: String = row
        .get(0)
        .map_err(|e| map_sqlite_err("read index_jobs.id", e))?;
    let root_raw: String = row
        .get(1)
        .map_err(|e| map_sqlite_err("read index_jobs.root_path", e))?;
    let status: String = row
        .get(2)
        .map_err(|e| map_sqlite_err("read index_jobs.status", e))?;
    let processed_raw: i64 = row
        .get(3)
        .map_err(|e| map_sqlite_err("read index_jobs.processed_items", e))?;
    let failed_raw: i64 = row
        .get(4)
        .map_err(|e| map_sqlite_err("read index_jobs.failed_items", e))?;
    let started_raw: String = row
        .get(5)
        .map_err(|e| map_sqlite_err("read index_jobs.started_at", e))?;
    let finished_raw: Option<String> = row
        .get(6)
        .map_err(|e| map_sqlite_err("read index_jobs.finished_at", e))?;

    Ok(IndexJobRecord {
        id: parse_id(&id_raw, "index_jobs.id")?,
        root_path: sql_to_path(root_raw, "index_jobs.root_path")?,
        status,
        processed_items: i64_to_u64(processed_raw, "index_jobs.processed_items")?,
        failed_items: i64_to_u64(failed_raw, "index_jobs.failed_items")?,
        started_at: parse_timestamp(&started_raw, "index_jobs.started_at")?,
        finished_at: parse_opt_timestamp(finished_raw, "index_jobs.finished_at")?,
    })
}

#[async_trait]
impl MetadataStore for SqliteStorage {
    async fn upsert_file(&self, record: &FileRecord) -> AtlasResult<()> {
        validate_non_empty(&record.name, "file.name")?;
        let path_str = path_to_sql(&record.path, "file.path")?.to_owned();
        let size_i64 = u64_to_i64(record.size_bytes, "file.size_bytes")?;
        let id_str = record.id.to_string();
        let name = record.name.clone();
        let extension = record.extension.clone();
        let content_hash = record.content_hash.clone();
        let modified_at = format_opt_timestamp(record.modified_at.as_ref());
        let indexed_at = format_opt_timestamp(record.indexed_at.as_ref());
        let is_missing = bool_to_sql(record.is_missing);

        self.with_connection_async(move |conn| {
            conn.execute(
                "INSERT INTO files (id, path, name, extension, size_bytes, content_hash, modified_at, indexed_at, is_missing)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                     path = excluded.path,
                     name = excluded.name,
                     extension = excluded.extension,
                     size_bytes = excluded.size_bytes,
                     content_hash = excluded.content_hash,
                     modified_at = excluded.modified_at,
                     indexed_at = excluded.indexed_at,
                     is_missing = excluded.is_missing",
                params![
                    id_str,
                    path_str,
                    name,
                    extension,
                    size_i64,
                    content_hash,
                    modified_at,
                    indexed_at,
                    is_missing
                ],
            )
            .map_err(|e| map_sqlite_err("upsert file record", e))?;
            Ok(())
        })
        .await
    }

    async fn get_file(&self, id: FileId) -> AtlasResult<Option<FileRecord>> {
        let id_str = id.to_string();
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, path, name, extension, size_bytes, content_hash, modified_at, indexed_at, is_missing
                     FROM files WHERE id = ?1",
                )
                .map_err(|e| map_sqlite_err("prepare get_file", e))?;
            let mut rows = stmt
                .query(params![id_str])
                .map_err(|e| map_sqlite_err("query get_file", e))?;
            match rows.next().map_err(|e| map_sqlite_err("next get_file", e))? {
                Some(row) => Ok(Some(decode_file_row(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    async fn get_file_by_path(&self, path: &Path) -> AtlasResult<Option<FileRecord>> {
        let path_str = path_to_sql(path, "file.path")?.to_owned();
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, path, name, extension, size_bytes, content_hash, modified_at, indexed_at, is_missing
                     FROM files WHERE path = ?1",
                )
                .map_err(|e| map_sqlite_err("prepare get_file_by_path", e))?;
            let mut rows = stmt
                .query(params![path_str])
                .map_err(|e| map_sqlite_err("query get_file_by_path", e))?;
            match rows
                .next()
                .map_err(|e| map_sqlite_err("next get_file_by_path", e))?
            {
                Some(row) => Ok(Some(decode_file_row(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    async fn list_files(&self, include_missing: bool) -> AtlasResult<Vec<FileRecord>> {
        self.with_connection_async(move |conn| {
            let sql = if include_missing {
                "SELECT id, path, name, extension, size_bytes, content_hash, modified_at, indexed_at, is_missing
                 FROM files ORDER BY path ASC"
            } else {
                "SELECT id, path, name, extension, size_bytes, content_hash, modified_at, indexed_at, is_missing
                 FROM files WHERE is_missing = 0 ORDER BY path ASC"
            };
            let mut stmt = conn
                .prepare(sql)
                .map_err(|e| map_sqlite_err("prepare list_files", e))?;
            let mut rows = stmt
                .query([])
                .map_err(|e| map_sqlite_err("query list_files", e))?;
            let mut out = Vec::new();
            while let Some(row) = rows
                .next()
                .map_err(|e| map_sqlite_err("next list_files", e))?
            {
                out.push(decode_file_row(row)?);
            }
            Ok(out)
        })
        .await
    }

    async fn mark_file_missing(&self, id: FileId) -> AtlasResult<()> {
        let id_str = id.to_string();
        self.with_connection_async(move |conn| {
            let affected = conn
                .execute(
                    "UPDATE files SET is_missing = 1 WHERE id = ?1",
                    params![id_str],
                )
                .map_err(|e| map_sqlite_err("mark_file_missing", e))?;
            if affected == 0 {
                return Err(AtlasError::NotFound {
                    entity: "File".to_owned(),
                    id: id.to_string(),
                });
            }
            Ok(())
        })
        .await
    }

    async fn delete_file(&self, id: FileId) -> AtlasResult<bool> {
        let id_str = id.to_string();
        self.with_connection_async(move |conn| {
            let affected = conn
                .execute("DELETE FROM files WHERE id = ?1", params![id_str])
                .map_err(|e| map_sqlite_err("delete_file", e))?;
            Ok(affected > 0)
        })
        .await
    }

    async fn upsert_tag(&self, tag: &TagRecord) -> AtlasResult<()> {
        validate_non_empty(&tag.name, "tag.name")?;
        let id_str = tag.id.to_string();
        let name = tag.name.clone();
        let color = tag.color.clone();
        let created_at = format_timestamp(&tag.created_at);

        self.with_connection_async(move |conn| {
            conn.execute(
                "INSERT INTO tags (id, name, color, created_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET
                     name = excluded.name,
                     color = excluded.color",
                params![id_str, name, color, created_at],
            )
            .map_err(|e| map_sqlite_err("upsert_tag", e))?;
            Ok(())
        })
        .await
    }

    async fn get_tag(&self, id: TagId) -> AtlasResult<Option<TagRecord>> {
        let id_str = id.to_string();
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare("SELECT id, name, color, created_at FROM tags WHERE id = ?1")
                .map_err(|e| map_sqlite_err("prepare get_tag", e))?;
            let mut rows = stmt
                .query(params![id_str])
                .map_err(|e| map_sqlite_err("query get_tag", e))?;
            match rows.next().map_err(|e| map_sqlite_err("next get_tag", e))? {
                Some(row) => Ok(Some(decode_tag_row(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    async fn list_tags(&self) -> AtlasResult<Vec<TagRecord>> {
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare("SELECT id, name, color, created_at FROM tags ORDER BY name ASC")
                .map_err(|e| map_sqlite_err("prepare list_tags", e))?;
            let mut rows = stmt
                .query([])
                .map_err(|e| map_sqlite_err("query list_tags", e))?;
            let mut out = Vec::new();
            while let Some(row) = rows
                .next()
                .map_err(|e| map_sqlite_err("next list_tags", e))?
            {
                out.push(decode_tag_row(row)?);
            }
            Ok(out)
        })
        .await
    }

    async fn delete_tag(&self, id: TagId) -> AtlasResult<bool> {
        let id_str = id.to_string();
        self.with_connection_async(move |conn| {
            let affected = conn
                .execute("DELETE FROM tags WHERE id = ?1", params![id_str])
                .map_err(|e| map_sqlite_err("delete_tag", e))?;
            Ok(affected > 0)
        })
        .await
    }

    async fn upsert_collection(&self, collection: &CollectionRecord) -> AtlasResult<()> {
        validate_non_empty(&collection.name, "collection.name")?;
        let id_str = collection.id.to_string();
        let name = collection.name.clone();
        let description = collection.description.clone();
        let created_at = format_timestamp(&collection.created_at);

        self.with_connection_async(move |conn| {
            conn.execute(
                "INSERT INTO collections (id, name, description, created_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET
                     name = excluded.name,
                     description = excluded.description",
                params![id_str, name, description, created_at],
            )
            .map_err(|e| map_sqlite_err("upsert_collection", e))?;
            Ok(())
        })
        .await
    }

    async fn get_collection(&self, id: CollectionId) -> AtlasResult<Option<CollectionRecord>> {
        let id_str = id.to_string();
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare("SELECT id, name, description, created_at FROM collections WHERE id = ?1")
                .map_err(|e| map_sqlite_err("prepare get_collection", e))?;
            let mut rows = stmt
                .query(params![id_str])
                .map_err(|e| map_sqlite_err("query get_collection", e))?;
            match rows
                .next()
                .map_err(|e| map_sqlite_err("next get_collection", e))?
            {
                Some(row) => Ok(Some(decode_collection_row(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    async fn list_collections(&self) -> AtlasResult<Vec<CollectionRecord>> {
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, description, created_at FROM collections ORDER BY name ASC",
                )
                .map_err(|e| map_sqlite_err("prepare list_collections", e))?;
            let mut rows = stmt
                .query([])
                .map_err(|e| map_sqlite_err("query list_collections", e))?;
            let mut out = Vec::new();
            while let Some(row) = rows
                .next()
                .map_err(|e| map_sqlite_err("next list_collections", e))?
            {
                out.push(decode_collection_row(row)?);
            }
            Ok(out)
        })
        .await
    }

    async fn delete_collection(&self, id: CollectionId) -> AtlasResult<bool> {
        let id_str = id.to_string();
        self.with_connection_async(move |conn| {
            let affected = conn
                .execute("DELETE FROM collections WHERE id = ?1", params![id_str])
                .map_err(|e| map_sqlite_err("delete_collection", e))?;
            Ok(affected > 0)
        })
        .await
    }

    async fn add_collection_item(
        &self,
        collection_id: CollectionId,
        node_id: NodeId,
    ) -> AtlasResult<()> {
        let col_str = collection_id.to_string();
        let node_str = node_id.to_string();
        let added_at = format_timestamp(&Utc::now());
        self.with_connection_async(move |conn| {
            conn.execute(
                "INSERT INTO collection_items (collection_id, node_id, added_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(collection_id, node_id) DO NOTHING",
                params![col_str, node_str, added_at],
            )
            .map_err(|e| map_sqlite_err("add_collection_item", e))?;
            Ok(())
        })
        .await
    }

    async fn remove_collection_item(
        &self,
        collection_id: CollectionId,
        node_id: NodeId,
    ) -> AtlasResult<bool> {
        let col_str = collection_id.to_string();
        let node_str = node_id.to_string();
        self.with_connection_async(move |conn| {
            let affected = conn
                .execute(
                    "DELETE FROM collection_items WHERE collection_id = ?1 AND node_id = ?2",
                    params![col_str, node_str],
                )
                .map_err(|e| map_sqlite_err("remove_collection_item", e))?;
            Ok(affected > 0)
        })
        .await
    }

    async fn list_collection_nodes(&self, collection_id: CollectionId) -> AtlasResult<Vec<NodeId>> {
        let col_str = collection_id.to_string();
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT node_id FROM collection_items
                     WHERE collection_id = ?1
                     ORDER BY added_at ASC",
                )
                .map_err(|e| map_sqlite_err("prepare list_collection_nodes", e))?;
            let mut rows = stmt
                .query(params![col_str])
                .map_err(|e| map_sqlite_err("query list_collection_nodes", e))?;
            let mut out = Vec::new();
            while let Some(row) = rows
                .next()
                .map_err(|e| map_sqlite_err("next list_collection_nodes", e))?
            {
                let raw: String = row
                    .get(0)
                    .map_err(|e| map_sqlite_err("read collection_items.node_id", e))?;
                out.push(parse_id(&raw, "collection_items.node_id")?);
            }
            Ok(out)
        })
        .await
    }

    async fn set_setting(&self, setting: &UserSettingRecord) -> AtlasResult<()> {
        validate_non_empty(&setting.key, "setting.key")?;
        serde_json::from_str::<serde_json::Value>(&setting.value_json).map_err(|e| {
            AtlasError::Validation(format!("setting.value_json is not valid JSON: {e}"))
        })?;

        let key = setting.key.clone();
        let value_json = setting.value_json.clone();
        let updated_at = format_timestamp(&setting.updated_at);
        self.with_connection_async(move |conn| {
            conn.execute(
                "INSERT INTO user_settings (key, value_json, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET
                     value_json = excluded.value_json,
                     updated_at = excluded.updated_at",
                params![key, value_json, updated_at],
            )
            .map_err(|e| map_sqlite_err("set_setting", e))?;
            Ok(())
        })
        .await
    }

    async fn get_setting(&self, key: &str) -> AtlasResult<Option<UserSettingRecord>> {
        validate_non_empty(key, "setting.key")?;
        let key = key.to_owned();
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare("SELECT key, value_json, updated_at FROM user_settings WHERE key = ?1")
                .map_err(|e| map_sqlite_err("prepare get_setting", e))?;
            let mut rows = stmt
                .query(params![key])
                .map_err(|e| map_sqlite_err("query get_setting", e))?;
            match rows
                .next()
                .map_err(|e| map_sqlite_err("next get_setting", e))?
            {
                Some(row) => Ok(Some(decode_setting_row(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    async fn list_settings(&self) -> AtlasResult<Vec<UserSettingRecord>> {
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare("SELECT key, value_json, updated_at FROM user_settings ORDER BY key ASC")
                .map_err(|e| map_sqlite_err("prepare list_settings", e))?;
            let mut rows = stmt
                .query([])
                .map_err(|e| map_sqlite_err("query list_settings", e))?;
            let mut out = Vec::new();
            while let Some(row) = rows
                .next()
                .map_err(|e| map_sqlite_err("next list_settings", e))?
            {
                out.push(decode_setting_row(row)?);
            }
            Ok(out)
        })
        .await
    }

    async fn delete_setting(&self, key: &str) -> AtlasResult<bool> {
        validate_non_empty(key, "setting.key")?;
        let key = key.to_owned();
        self.with_connection_async(move |conn| {
            let affected = conn
                .execute("DELETE FROM user_settings WHERE key = ?1", params![key])
                .map_err(|e| map_sqlite_err("delete_setting", e))?;
            Ok(affected > 0)
        })
        .await
    }
}

#[async_trait]
impl ContentStore for SqliteStorage {
    async fn put_extracted_text(&self, file_id: FileId, text: &str) -> AtlasResult<()> {
        let id_str = file_id.to_string();
        let text = text.to_owned();
        let updated_at = format_timestamp(&Utc::now());
        self.with_connection_async(move |conn| {
            conn.execute(
                "INSERT INTO extracted_contents (file_id, text_content, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(file_id) DO UPDATE SET
                     text_content = excluded.text_content,
                     updated_at = excluded.updated_at",
                params![id_str, text, updated_at],
            )
            .map_err(|e| map_sqlite_err("put_extracted_text", e))?;
            Ok(())
        })
        .await
    }

    async fn get_extracted_text(&self, file_id: FileId) -> AtlasResult<Option<String>> {
        let id_str = file_id.to_string();
        self.with_connection_async(move |conn| {
            conn.query_row(
                "SELECT text_content FROM extracted_contents WHERE file_id = ?1",
                params![id_str],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| map_sqlite_err("get_extracted_text", e))
        })
        .await
    }

    async fn delete_extracted_text(&self, file_id: FileId) -> AtlasResult<()> {
        let id_str = file_id.to_string();
        self.with_connection_async(move |conn| {
            conn.execute(
                "DELETE FROM extracted_contents WHERE file_id = ?1",
                params![id_str],
            )
            .map_err(|e| map_sqlite_err("delete_extracted_text", e))?;
            Ok(())
        })
        .await
    }
}

#[async_trait]
impl GraphStore for SqliteStorage {
    async fn upsert_node(&self, node: &NodeRecord) -> AtlasResult<()> {
        validate_enum_slug(&node.kind, VALID_NODE_KINDS, "node.kind")?;
        validate_non_empty(&node.title, "node.title")?;
        let id_str = node.id.to_string();
        let kind = node.kind.clone();
        let title = node.title.clone();
        let file_id = node.file_id.map(|f| f.to_string());
        let created_at = format_timestamp(&node.created_at);
        let updated_at = format_timestamp(&node.updated_at);

        self.with_connection_async(move |conn| {
            conn.execute(
                "INSERT INTO nodes (id, kind, title, file_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET
                     kind = excluded.kind,
                     title = excluded.title,
                     file_id = excluded.file_id,
                     updated_at = excluded.updated_at",
                params![id_str, kind, title, file_id, created_at, updated_at],
            )
            .map_err(|e| map_sqlite_err("upsert_node", e))?;
            Ok(())
        })
        .await
    }

    async fn get_node(&self, id: NodeId) -> AtlasResult<Option<NodeRecord>> {
        let id_str = id.to_string();
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, kind, title, file_id, created_at, updated_at
                     FROM nodes WHERE id = ?1",
                )
                .map_err(|e| map_sqlite_err("prepare get_node", e))?;
            let mut rows = stmt
                .query(params![id_str])
                .map_err(|e| map_sqlite_err("query get_node", e))?;
            match rows
                .next()
                .map_err(|e| map_sqlite_err("next get_node", e))?
            {
                Some(row) => Ok(Some(decode_node_row(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    async fn list_nodes(&self, kind: Option<&str>) -> AtlasResult<Vec<NodeRecord>> {
        if let Some(k) = kind {
            validate_enum_slug(k, VALID_NODE_KINDS, "node.kind")?;
        }
        let kind_owned = kind.map(str::to_owned);
        self.with_connection_async(move |conn| {
            let mut out = Vec::new();
            if let Some(k) = kind_owned {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, kind, title, file_id, created_at, updated_at
                         FROM nodes WHERE kind = ?1 ORDER BY created_at ASC",
                    )
                    .map_err(|e| map_sqlite_err("prepare list_nodes(kind)", e))?;
                let mut rows = stmt
                    .query(params![k])
                    .map_err(|e| map_sqlite_err("query list_nodes(kind)", e))?;
                while let Some(row) = rows
                    .next()
                    .map_err(|e| map_sqlite_err("next list_nodes(kind)", e))?
                {
                    out.push(decode_node_row(row)?);
                }
            } else {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, kind, title, file_id, created_at, updated_at
                         FROM nodes ORDER BY created_at ASC",
                    )
                    .map_err(|e| map_sqlite_err("prepare list_nodes", e))?;
                let mut rows = stmt
                    .query([])
                    .map_err(|e| map_sqlite_err("query list_nodes", e))?;
                while let Some(row) = rows
                    .next()
                    .map_err(|e| map_sqlite_err("next list_nodes", e))?
                {
                    out.push(decode_node_row(row)?);
                }
            }
            Ok(out)
        })
        .await
    }

    async fn delete_node(&self, id: NodeId) -> AtlasResult<bool> {
        let id_str = id.to_string();
        self.with_connection_async(move |conn| {
            let affected = conn
                .execute("DELETE FROM nodes WHERE id = ?1", params![id_str])
                .map_err(|e| map_sqlite_err("delete_node", e))?;
            Ok(affected > 0)
        })
        .await
    }

    async fn upsert_edge(&self, edge: &EdgeRecord) -> AtlasResult<()> {
        validate_enum_slug(&edge.kind, VALID_EDGE_KINDS, "edge.kind")?;
        if edge.source_node_id == edge.target_node_id {
            return Err(AtlasError::Validation(
                "edge cannot connect a node to itself".to_owned(),
            ));
        }
        if !edge.is_manual
            && !edge
                .provenance
                .as_deref()
                .is_some_and(|p| !p.trim().is_empty())
        {
            return Err(AtlasError::Validation(
                "automatic edge must include non-empty provenance (spec.md 10.4)".to_owned(),
            ));
        }

        let id_str = edge.id.to_string();
        let source_str = edge.source_node_id.to_string();
        let target_str = edge.target_node_id.to_string();
        let kind = edge.kind.clone();
        let is_manual = bool_to_sql(edge.is_manual);
        let provenance = edge.provenance.clone();
        let created_at = format_timestamp(&edge.created_at);

        self.with_connection_async(move |conn| {
            conn.execute(
                "INSERT INTO edges (id, source_node_id, target_node_id, kind, is_manual, provenance, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO UPDATE SET
                     source_node_id = excluded.source_node_id,
                     target_node_id = excluded.target_node_id,
                     kind = excluded.kind,
                     is_manual = excluded.is_manual,
                     provenance = excluded.provenance",
                params![
                    id_str,
                    source_str,
                    target_str,
                    kind,
                    is_manual,
                    provenance,
                    created_at
                ],
            )
            .map_err(|e| map_sqlite_err("upsert_edge", e))?;
            Ok(())
        })
        .await
    }

    async fn get_edge(&self, id: EdgeId) -> AtlasResult<Option<EdgeRecord>> {
        let id_str = id.to_string();
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, source_node_id, target_node_id, kind, is_manual, provenance, created_at
                     FROM edges WHERE id = ?1",
                )
                .map_err(|e| map_sqlite_err("prepare get_edge", e))?;
            let mut rows = stmt
                .query(params![id_str])
                .map_err(|e| map_sqlite_err("query get_edge", e))?;
            match rows.next().map_err(|e| map_sqlite_err("next get_edge", e))? {
                Some(row) => Ok(Some(decode_edge_row(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    async fn edges_for_node(&self, node_id: NodeId) -> AtlasResult<Vec<EdgeRecord>> {
        let node_str = node_id.to_string();
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, source_node_id, target_node_id, kind, is_manual, provenance, created_at
                     FROM edges
                     WHERE source_node_id = ?1 OR target_node_id = ?1
                     ORDER BY created_at ASC",
                )
                .map_err(|e| map_sqlite_err("prepare edges_for_node", e))?;
            let mut rows = stmt
                .query(params![node_str])
                .map_err(|e| map_sqlite_err("query edges_for_node", e))?;
            let mut out = Vec::new();
            while let Some(row) = rows
                .next()
                .map_err(|e| map_sqlite_err("next edges_for_node", e))?
            {
                out.push(decode_edge_row(row)?);
            }
            Ok(out)
        })
        .await
    }

    async fn delete_edge(&self, id: EdgeId) -> AtlasResult<bool> {
        let id_str = id.to_string();
        self.with_connection_async(move |conn| {
            let affected = conn
                .execute("DELETE FROM edges WHERE id = ?1", params![id_str])
                .map_err(|e| map_sqlite_err("delete_edge", e))?;
            Ok(affected > 0)
        })
        .await
    }

    async fn clear_auto_edges_by_provenance(&self, provenance: &str) -> AtlasResult<u64> {
        validate_non_empty(provenance, "edge.provenance")?;
        let provenance = provenance.to_owned();
        self.with_connection_async(move |conn| {
            // Strictly enforces spec.md 10.5: manual edges (`is_manual = 1`) are NEVER deleted.
            let deleted = conn
                .execute(
                    "DELETE FROM edges WHERE is_manual = 0 AND provenance = ?1",
                    params![provenance],
                )
                .map_err(|e| map_sqlite_err("clear_auto_edges_by_provenance", e))?;
            Ok(deleted as u64)
        })
        .await
    }

    async fn attach_tag(&self, node_id: NodeId, tag_id: TagId) -> AtlasResult<()> {
        let node_str = node_id.to_string();
        let tag_str = tag_id.to_string();
        let tagged_at = format_timestamp(&Utc::now());
        self.with_connection_async(move |conn| {
            conn.execute(
                "INSERT INTO node_tags (node_id, tag_id, tagged_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(node_id, tag_id) DO NOTHING",
                params![node_str, tag_str, tagged_at],
            )
            .map_err(|e| map_sqlite_err("attach_tag", e))?;
            Ok(())
        })
        .await
    }

    async fn detach_tag(&self, node_id: NodeId, tag_id: TagId) -> AtlasResult<bool> {
        let node_str = node_id.to_string();
        let tag_str = tag_id.to_string();
        self.with_connection_async(move |conn| {
            let affected = conn
                .execute(
                    "DELETE FROM node_tags WHERE node_id = ?1 AND tag_id = ?2",
                    params![node_str, tag_str],
                )
                .map_err(|e| map_sqlite_err("detach_tag", e))?;
            Ok(affected > 0)
        })
        .await
    }

    async fn tags_for_node(&self, node_id: NodeId) -> AtlasResult<Vec<TagRecord>> {
        let node_str = node_id.to_string();
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT t.id, t.name, t.color, t.created_at
                     FROM tags t
                     INNER JOIN node_tags nt ON nt.tag_id = t.id
                     WHERE nt.node_id = ?1
                     ORDER BY t.name ASC",
                )
                .map_err(|e| map_sqlite_err("prepare tags_for_node", e))?;
            let mut rows = stmt
                .query(params![node_str])
                .map_err(|e| map_sqlite_err("query tags_for_node", e))?;
            let mut out = Vec::new();
            while let Some(row) = rows
                .next()
                .map_err(|e| map_sqlite_err("next tags_for_node", e))?
            {
                out.push(decode_tag_row(row)?);
            }
            Ok(out)
        })
        .await
    }

    async fn nodes_for_tag(&self, tag_id: TagId) -> AtlasResult<Vec<NodeId>> {
        let tag_str = tag_id.to_string();
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT node_id FROM node_tags
                     WHERE tag_id = ?1
                     ORDER BY tagged_at ASC",
                )
                .map_err(|e| map_sqlite_err("prepare nodes_for_tag", e))?;
            let mut rows = stmt
                .query(params![tag_str])
                .map_err(|e| map_sqlite_err("query nodes_for_tag", e))?;
            let mut out = Vec::new();
            while let Some(row) = rows
                .next()
                .map_err(|e| map_sqlite_err("next nodes_for_tag", e))?
            {
                let raw: String = row
                    .get(0)
                    .map_err(|e| map_sqlite_err("read node_tags.node_id", e))?;
                out.push(parse_id(&raw, "node_tags.node_id")?);
            }
            Ok(out)
        })
        .await
    }
}

#[async_trait]
impl IndexJobStore for SqliteStorage {
    async fn upsert_index_job(&self, job: &IndexJobRecord) -> AtlasResult<()> {
        validate_index_job_status(&job.status)?;
        let root_str = path_to_sql(&job.root_path, "index_job.root_path")?.to_owned();
        let processed = u64_to_i64(job.processed_items, "index_job.processed_items")?;
        let failed = u64_to_i64(job.failed_items, "index_job.failed_items")?;
        let id_str = job.id.to_string();
        let status = job.status.clone();
        let started_at = format_timestamp(&job.started_at);
        let finished_at = format_opt_timestamp(job.finished_at.as_ref());

        self.with_connection_async(move |conn| {
            conn.execute(
                "INSERT INTO index_jobs (id, root_path, status, processed_items, failed_items, started_at, finished_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO UPDATE SET
                     root_path = excluded.root_path,
                     status = excluded.status,
                     processed_items = excluded.processed_items,
                     failed_items = excluded.failed_items,
                     finished_at = excluded.finished_at",
                params![id_str, root_str, status, processed, failed, started_at, finished_at],
            )
            .map_err(|e| map_sqlite_err("upsert_index_job", e))?;
            Ok(())
        })
        .await
    }

    async fn get_index_job(&self, id: IndexJobId) -> AtlasResult<Option<IndexJobRecord>> {
        let id_str = id.to_string();
        self.with_connection_async(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, root_path, status, processed_items, failed_items, started_at, finished_at
                     FROM index_jobs WHERE id = ?1",
                )
                .map_err(|e| map_sqlite_err("prepare get_index_job", e))?;
            let mut rows = stmt
                .query(params![id_str])
                .map_err(|e| map_sqlite_err("query get_index_job", e))?;
            match rows
                .next()
                .map_err(|e| map_sqlite_err("next get_index_job", e))?
            {
                Some(row) => Ok(Some(decode_index_job_row(row)?)),
                None => Ok(None),
            }
        })
        .await
    }

    async fn list_index_jobs(&self, status: Option<&str>) -> AtlasResult<Vec<IndexJobRecord>> {
        if let Some(s) = status {
            validate_index_job_status(s)?;
        }
        let status_owned = status.map(str::to_owned);
        self.with_connection_async(move |conn| {
            let mut out = Vec::new();
            if let Some(s) = status_owned {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, root_path, status, processed_items, failed_items, started_at, finished_at
                         FROM index_jobs WHERE status = ?1 ORDER BY started_at DESC",
                    )
                    .map_err(|e| map_sqlite_err("prepare list_index_jobs(status)", e))?;
                let mut rows = stmt
                    .query(params![s])
                    .map_err(|e| map_sqlite_err("query list_index_jobs(status)", e))?;
                while let Some(row) = rows
                    .next()
                    .map_err(|e| map_sqlite_err("next list_index_jobs(status)", e))?
                {
                    out.push(decode_index_job_row(row)?);
                }
            } else {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, root_path, status, processed_items, failed_items, started_at, finished_at
                         FROM index_jobs ORDER BY started_at DESC",
                    )
                    .map_err(|e| map_sqlite_err("prepare list_index_jobs", e))?;
                let mut rows = stmt
                    .query([])
                    .map_err(|e| map_sqlite_err("query list_index_jobs", e))?;
                while let Some(row) = rows
                    .next()
                    .map_err(|e| map_sqlite_err("next list_index_jobs", e))?
                {
                    out.push(decode_index_job_row(row)?);
                }
            }
            Ok(out)
        })
        .await
    }

    async fn delete_index_job(&self, id: IndexJobId) -> AtlasResult<bool> {
        let id_str = id.to_string();
        self.with_connection_async(move |conn| {
            let affected = conn
                .execute("DELETE FROM index_jobs WHERE id = ?1", params![id_str])
                .map_err(|e| map_sqlite_err("delete_index_job", e))?;
            Ok(affected > 0)
        })
        .await
    }
}
