//! Book-file writes: assets, insert, refresh, presence, hash.

use crate::Db;
use crate::db_err;
use crate::exec_files::{
    FileInsert, file_at_norm_on, file_at_path_on, find_present_by_hash_on, get_file_on,
    insert_file_on, list_files_by_collection_on, mark_missing_on, refresh_file_on,
    set_file_hash_on, set_file_present_on, touch_file_on, update_file_format_on,
    update_file_paths_on, upsert_asset_on,
};
use crate::{BookFileRow, StorageError};

impl Db {
    pub async fn upsert_asset(
        &self,
        book_id: i64,
        kind: &str,
        variant: &str,
        path: &str,
        source_file_id: Option<i64>,
    ) -> Result<(), StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        upsert_asset_on(&mut conn, book_id, kind, variant, path, source_file_id).await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_file(
        &self,
        book_id: i64,
        collection_id: i64,
        raw: &str,
        norm: &str,
        format: &str,
        size: i64,
        mtime_ns: i64,
        fingerprint: &str,
        content_hash: Option<&str>,
    ) -> Result<BookFileRow, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        insert_file_on(
            &mut conn,
            FileInsert {
                book_id,
                collection_id,
                raw,
                norm,
                format,
                size,
                mtime_ns,
                fingerprint,
                content_hash,
            },
        )
        .await
    }
    pub async fn get_file(&self, id: i64) -> Result<BookFileRow, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        get_file_on(&mut conn, id).await
    }
    pub async fn list_files_by_collection(
        &self,
        collection_id: i64,
    ) -> Result<Vec<BookFileRow>, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        list_files_by_collection_on(&mut conn, collection_id).await
    }
    pub async fn touch_file(&self, id: i64) -> Result<(), StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        touch_file_on(&mut conn, id).await
    }
    pub async fn refresh_file(
        &self,
        id: i64,
        size: i64,
        mtime_ns: i64,
        fingerprint: &str,
    ) -> Result<(), StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        refresh_file_on(&mut conn, id, size, mtime_ns, fingerprint).await
    }
    pub async fn set_file_hash(&self, id: i64, hash: &str) -> Result<(), StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        set_file_hash_on(&mut conn, id, hash).await
    }
    pub async fn update_file_format(&self, id: i64, format: &str) -> Result<(), StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        update_file_format_on(&mut conn, id, format).await
    }
    pub async fn set_file_present(&self, id: i64) -> Result<(), StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        set_file_present_on(&mut conn, id).await
    }
    pub async fn update_file_paths(
        &self,
        id: i64,
        raw: &str,
        norm: &str,
    ) -> Result<(), StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        update_file_paths_on(&mut conn, id, raw, norm).await
    }
    pub async fn mark_missing(&self, ids: &[i64]) -> Result<u64, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        mark_missing_on(&mut conn, ids).await
    }
    pub async fn find_present_by_hash(
        &self,
        collection_id: i64,
        hash: &str,
    ) -> Result<Vec<BookFileRow>, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        find_present_by_hash_on(&mut conn, collection_id, hash).await
    }
    /// Any row of one collection at a raw path (transfer alias probe).
    pub async fn file_at_path(
        &self,
        collection_id: i64,
        raw: &str,
    ) -> Result<Option<BookFileRow>, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        file_at_path_on(&mut conn, collection_id, raw).await
    }
    /// Any row of one collection at a normalized path (NFC collision probe).
    pub async fn file_at_norm(
        &self,
        collection_id: i64,
        norm: &str,
    ) -> Result<Option<BookFileRow>, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        file_at_norm_on(&mut conn, collection_id, norm).await
    }
    /// Every flattened reference-transfer marker recorded for one
    /// collection (scanner input: suppress exactly-matching fresh
    /// candidates). The SQL filter selects marker rows carrying an
    /// entry for the collection, then decodes them in Rust; transfers
    /// are rare, so the row set is tiny.
    pub async fn list_transferred_marks(
        &self,
        collection_id: i64,
    ) -> Result<Vec<crate::TransferredMark>, StorageError> {
        let rows: Vec<(Option<String>,)> = sqlx::query_as(
            "SELECT transferred_from_json FROM book_files
              WHERE transferred_from_json IS NOT NULL
                AND EXISTS (SELECT 1 FROM json_each(
                        transferred_from_json, '$.transferred_from')
                     WHERE json_extract(value, '$.collection_id') = ?)",
        )
        .bind(collection_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let mut marks = Vec::new();
        for (raw,) in rows {
            marks.extend(crate::helpers::parse_transferred_marks(raw.as_deref()));
        }
        marks.retain(|m| m.source_collection_id == collection_id);
        Ok(marks)
    }
}
