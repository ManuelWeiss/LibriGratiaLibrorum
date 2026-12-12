//! Transactional book-file writes (insert / refresh / presence / hash).

use crate::Tx;
use crate::exec_files::{mark_missing_on, refresh_file_on, set_file_hash_on};
use crate::exec_files_io::{
    FileInsert, find_present_by_hash_on, get_file_on, insert_file_on, set_file_present_on,
    touch_file_on, update_file_format_on, update_file_paths_on,
};
use crate::{BookFileRow, StorageError};

impl<'c> Tx<'c> {
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_file(
        &mut self,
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
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        insert_file_on(
            conn,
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
    pub async fn get_file(&mut self, id: i64) -> Result<BookFileRow, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        get_file_on(conn, id).await
    }
    pub async fn touch_file(&mut self, id: i64) -> Result<(), StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        touch_file_on(conn, id).await
    }
    pub async fn refresh_file(
        &mut self,
        id: i64,
        size: i64,
        mtime_ns: i64,
        fingerprint: &str,
    ) -> Result<(), StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        refresh_file_on(conn, id, size, mtime_ns, fingerprint).await
    }
    pub async fn set_file_hash(&mut self, id: i64, hash: &str) -> Result<(), StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        set_file_hash_on(conn, id, hash).await
    }
    pub async fn update_file_format(&mut self, id: i64, format: &str) -> Result<(), StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        update_file_format_on(conn, id, format).await
    }
    pub async fn set_file_present(&mut self, id: i64) -> Result<(), StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        set_file_present_on(conn, id).await
    }
    pub async fn update_file_paths(
        &mut self,
        id: i64,
        raw: &str,
        norm: &str,
    ) -> Result<(), StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        update_file_paths_on(conn, id, raw, norm).await
    }
    pub async fn mark_missing(&mut self, ids: &[i64]) -> Result<u64, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        mark_missing_on(conn, ids).await
    }
    pub async fn find_present_by_hash(
        &mut self,
        collection_id: i64,
        hash: &str,
    ) -> Result<Vec<BookFileRow>, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        find_present_by_hash_on(conn, collection_id, hash).await
    }
}
