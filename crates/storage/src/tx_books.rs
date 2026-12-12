//! Transactional book writes (insert / metadata / ensure / patch).

use crate::Tx;
use crate::exec::{ensure_author_on, ensure_publisher_on, ensure_series_on, ensure_tag_on};
use crate::exec_books::{
    BookInsert, BookPatch, BookUpdate, get_book_on, insert_book_on, patch_book_metadata_on,
    update_book_metadata_on,
};
use crate::{BookRow, StorageError};

impl<'c> Tx<'c> {
    pub async fn ensure_author(&mut self, name: &str) -> Result<i64, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        ensure_author_on(conn, name).await
    }
    pub async fn ensure_series(&mut self, name: &str) -> Result<i64, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        ensure_series_on(conn, name).await
    }
    pub async fn ensure_tag(&mut self, name: &str) -> Result<i64, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        ensure_tag_on(conn, name).await
    }
    pub async fn ensure_publisher(&mut self, name: &str) -> Result<i64, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        ensure_publisher_on(conn, name).await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_book(
        &mut self,
        title: &str,
        title_sort: &str,
        series: Option<&str>,
        series_index: Option<f64>,
        publisher: Option<&str>,
        language: Option<&str>,
        description: Option<&str>,
    ) -> Result<BookRow, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        insert_book_on(
            conn,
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
    pub async fn get_book(&mut self, id: i64) -> Result<BookRow, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        get_book_on(conn, id).await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn update_book_metadata(
        &mut self,
        id: i64,
        title: &str,
        title_sort: &str,
        series: Option<&str>,
        series_index: Option<f64>,
        publisher: Option<&str>,
        language: Option<&str>,
        description: Option<&str>,
    ) -> Result<(), StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        update_book_metadata_on(
            conn,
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
    /// Transactional variant of [`Db::patch_book_metadata`] (bulk edits
    /// land atomically with their outbox audit event).
    #[allow(clippy::too_many_arguments)]
    pub async fn patch_book_metadata(
        &mut self,
        id: i64,
        title: &str,
        title_sort: &str,
        series: Option<&str>,
        series_index: Option<f64>,
        publisher: Option<&str>,
        pubdate: Option<&str>,
        language: Option<&str>,
        description: Option<&str>,
        source_rating: Option<i64>,
    ) -> Result<(), StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        patch_book_metadata_on(
            conn,
            BookPatch {
                id,
                title,
                title_sort,
                series,
                series_index,
                publisher,
                pubdate,
                language,
                description,
                source_rating,
            },
        )
        .await
    }
}
