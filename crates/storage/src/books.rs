//! Book writes: dedup ensures, insert, metadata update, hide.

use crate::Db;
use crate::db_err;
use crate::exec::{ensure_author_on, ensure_publisher_on, ensure_series_on, ensure_tag_on};
use crate::exec_books::{
    BookInsert, BookUpdate, get_book_on, insert_book_on, update_book_metadata_on,
};
use crate::{BookRow, StorageError};

impl Db {
    pub async fn ensure_author(&self, name: &str) -> Result<i64, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        ensure_author_on(&mut conn, name).await
    }
    pub async fn ensure_series(&self, name: &str) -> Result<i64, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        ensure_series_on(&mut conn, name).await
    }
    pub async fn ensure_tag(&self, name: &str) -> Result<i64, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        ensure_tag_on(&mut conn, name).await
    }
    pub async fn ensure_publisher(&self, name: &str) -> Result<i64, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        ensure_publisher_on(&mut conn, name).await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_book(
        &self,
        title: &str,
        title_sort: &str,
        series: Option<&str>,
        series_index: Option<f64>,
        publisher: Option<&str>,
        language: Option<&str>,
        description: Option<&str>,
    ) -> Result<BookRow, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        insert_book_on(
            &mut conn,
            BookInsert {
                title,
                title_sort,
                series,
                series_index,
                publisher,
                language,
                description,
            },
        )
        .await
    }
    pub async fn get_book(&self, id: i64) -> Result<BookRow, StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        get_book_on(&mut conn, id).await
    }
    pub async fn get_book_by_uuid(&self, uuid: &str) -> Result<BookRow, StorageError> {
        sqlx::query_as::<_, BookRow>("SELECT * FROM books WHERE uuid = ?")
            .bind(uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("book uuid {uuid}")))
    }
    /// Rescan metadata refresh: files are the source of truth in Phase 1
    /// (no user edits exist yet to protect).
    #[allow(clippy::too_many_arguments)]
    pub async fn update_book_metadata(
        &self,
        id: i64,
        title: &str,
        title_sort: &str,
        series: Option<&str>,
        series_index: Option<f64>,
        publisher: Option<&str>,
        language: Option<&str>,
        description: Option<&str>,
    ) -> Result<(), StorageError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        update_book_metadata_on(
            &mut conn,
            BookUpdate {
                id,
                title,
                title_sort,
                series,
                series_index,
                publisher,
                language,
                description,
            },
        )
        .await
    }
    /// Soft-hide / unhide a book (lifecycle delete is a hide; hidden
    /// books are excluded from every visible-book query).
    pub async fn set_book_hidden(&self, book_id: i64, hidden: bool) -> Result<(), StorageError> {
        sqlx::query("UPDATE books SET hidden = ?, updated_at = datetime('now') WHERE id = ?")
            .bind(hidden)
            .bind(book_id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }
}
