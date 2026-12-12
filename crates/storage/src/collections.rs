//! Collection rows + per-actor visibility (`visible_collections`).

use crate::Db;
use crate::db_err;
use crate::{CollectionRow, StorageError, VisibleCollection, new_uuid};
use lgl_core::CollectionMode;

impl Db {
    pub async fn create_collection(
        &self,
        name: &str,
        root_path: &str,
        mode: CollectionMode,
        follow_symlinks: bool,
        owner: Option<&str>,
    ) -> Result<CollectionRow, StorageError> {
        let mode_s = match mode {
            CollectionMode::Readonly => "readonly",
            CollectionMode::Managed => "managed",
        };
        let uuid = new_uuid();
        sqlx::query(
            "INSERT INTO collections (uuid, name, root_path, mode, follow_symlinks, owner_user_id)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&uuid)
        .bind(name)
        .bind(root_path)
        .bind(mode_s)
        .bind(follow_symlinks)
        .bind(owner)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        self.get_collection_by_name(name).await
    }
    pub async fn get_collection_by_name(&self, name: &str) -> Result<CollectionRow, StorageError> {
        sqlx::query_as::<_, CollectionRow>("SELECT * FROM collections WHERE name = ?")
            .bind(name)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("collection {name}")))
    }
    pub async fn get_collection(&self, id: i64) -> Result<CollectionRow, StorageError> {
        sqlx::query_as::<_, CollectionRow>("SELECT * FROM collections WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("collection id {id}")))
    }
    pub async fn list_collections(&self) -> Result<Vec<CollectionRow>, StorageError> {
        sqlx::query_as::<_, CollectionRow>("SELECT * FROM collections ORDER BY name")
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
    }
    pub async fn user_collection_ids(
        &self,
        user_id: i64,
    ) -> Result<Vec<(i64, String)>, StorageError> {
        sqlx::query_as::<_, (i64, String)>(
            "SELECT collection_id, level FROM collection_access WHERE user_id = ?",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }
    /// Collections the actor may read, with the access level and a
    /// post-filter book count (present files in that collection only).
    /// Admins see every collection as `write`; other users see only rows
    /// in `collection_access`. Filtering is in SQL.
    pub async fn visible_collections(
        &self,
        user_id: i64,
        is_admin: bool,
    ) -> Result<Vec<VisibleCollection>, StorageError> {
        if is_admin {
            sqlx::query_as::<_, VisibleCollection>(
                "SELECT c.id, c.uuid, c.name, c.root_path, c.mode, c.follow_symlinks,
                        c.scan_interval_secs, c.settings_json, c.owner_user_id,
                        c.created_at,
                        'write' AS level,
                        (SELECT COUNT(DISTINCT bf.book_id)
                           FROM book_files bf
                          WHERE bf.collection_id = c.id AND bf.status = 'present') AS book_count
                 FROM collections c ORDER BY c.name",
            )
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
        } else {
            sqlx::query_as::<_, VisibleCollection>(
                "SELECT c.id, c.uuid, c.name, c.root_path, c.mode, c.follow_symlinks,
                        c.scan_interval_secs, c.settings_json, c.owner_user_id,
                        c.created_at,
                        ca.level AS level,
                        (SELECT COUNT(DISTINCT bf.book_id)
                           FROM book_files bf
                          WHERE bf.collection_id = c.id AND bf.status = 'present') AS book_count
                 FROM collections c
                 JOIN collection_access ca ON ca.collection_id = c.id
                 WHERE ca.user_id = ? AND ca.level IN ('read', 'write')
                 ORDER BY c.name",
            )
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
        }
    }
}
