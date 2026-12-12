//! Book-file writes: assets, insert, refresh, presence, hash.

use crate::Db;
use crate::db_err;
use crate::exec_files::{
    list_files_by_collection_on, mark_missing_on, refresh_file_on, set_file_hash_on,
    upsert_asset_on,
};
use crate::exec_files_io::{
    FileInsert, find_present_by_hash_on, get_file_on, insert_file_on, set_file_present_on,
    touch_file_on, update_file_format_on, update_file_paths_on,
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
}
