//! `Tx` single-connection transaction wrapper: shelf batch, fields,
//! and fill-if-empty writes.
//!
//! One module: the `Tx` facade methods are thin wrappers over the
//! `exec_*_on` connection functions, grouped here with the small set
//! carrying their own SQL. File writes live in `tx_files.rs`, book
//! writes in `tx_books.rs`, lifecycle (merge/split) in
//! `tx_lifecycle.rs` — split by area, not by length.

use crate::Db;
use crate::db_err;
use crate::exec::{
    count_book_authors_on, count_book_tags_on, ensure_field_definition_on, has_field_value_on,
    identifier_exists_on, insert_field_value_on,
};
use crate::exec_files::list_files_by_collection_on;
use crate::{BookFileRow, ShelfBookAdd, StorageError};

/// A single SQLite transaction: every scan commit lands books, files and
/// outbox events atomically. `&mut *tx` is the sqlx executor; the SQL
/// mirrors the `Db` methods above statement for statement.
pub struct Tx<'c> {
    pub(crate) tx: sqlx::Transaction<'c, sqlx::Sqlite>,
}

impl<'c> std::fmt::Debug for Tx<'c> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tx").finish_non_exhaustive()
    }
}

impl Db {
    pub async fn transaction(&self) -> Result<Tx<'_>, StorageError> {
        Ok(Tx {
            tx: self.pool.begin().await.map_err(db_err)?,
        })
    }
}

impl<'c> Tx<'c> {
    pub async fn commit(self) -> Result<(), StorageError> {
        self.tx.commit().await.map_err(db_err)
    }

    pub async fn outbox_emit(
        &mut self,
        topic: &str,
        payload_json: &str,
    ) -> Result<(), StorageError> {
        sqlx::query("INSERT INTO outbox (topic, payload_json) VALUES (?, ?)")
            .bind(topic)
            .bind(payload_json)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// Batch shelf insert inside this transaction. Checks and inserts
    /// run on the same connection; the caller commits only on
    /// [`ShelfBookAdd::Added`], so any other outcome rolls back with
    /// zero writes. Every book is resolved before any insert, so a
    /// single invisible/nonexistent uuid rejects the whole batch
    /// without partial rows even before rollback.
    pub async fn add_shelf_books(
        &mut self,
        user_id: i64,
        is_admin: bool,
        shelf_uuid: &str,
        book_uuids: &[String],
    ) -> Result<ShelfBookAdd, StorageError> {
        let shelf_id: Option<i64> =
            sqlx::query_scalar("SELECT id FROM shelves WHERE uuid = ? AND user_id = ?")
                .bind(shelf_uuid)
                .bind(user_id)
                .fetch_optional(&mut *self.tx)
                .await
                .map_err(db_err)?;
        let Some(shelf_id) = shelf_id else {
            return Ok(ShelfBookAdd::ShelfNotFound);
        };
        let mut book_ids: Vec<i64> = Vec::with_capacity(book_uuids.len());
        for book_uuid in book_uuids {
            let book_id: Option<i64> = if is_admin {
                sqlx::query_scalar(
                    "SELECT b.id FROM books b
                     WHERE b.uuid = ? AND b.hidden = 0 AND EXISTS (
                           SELECT 1 FROM book_files bf
                            WHERE bf.book_id = b.id AND bf.status = 'present')",
                )
                .bind(book_uuid)
                .fetch_optional(&mut *self.tx)
                .await
                .map_err(db_err)?
            } else {
                sqlx::query_scalar(
                    "SELECT b.id FROM books b
                     WHERE b.uuid = ? AND b.hidden = 0 AND EXISTS (
                           SELECT 1 FROM book_files bf
                             JOIN collection_access ca ON ca.collection_id = bf.collection_id
                            WHERE bf.book_id = b.id AND bf.status = 'present'
                              AND ca.user_id = ? AND ca.level IN ('read', 'write'))",
                )
                .bind(book_uuid)
                .bind(user_id)
                .fetch_optional(&mut *self.tx)
                .await
                .map_err(db_err)?
            };
            let Some(book_id) = book_id else {
                return Ok(ShelfBookAdd::BookNotVisible);
            };
            book_ids.push(book_id);
        }
        for book_id in book_ids {
            sqlx::query(
                "INSERT OR IGNORE INTO shelf_books (shelf_id, book_id, position)
                 SELECT ?, ?, COALESCE((SELECT MAX(position) FROM shelf_books WHERE shelf_id = ?), -1) + 1",
            )
            .bind(shelf_id)
            .bind(book_id)
            .bind(shelf_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        }
        Ok(ShelfBookAdd::Added)
    }
    pub async fn list_files_by_collection(
        &mut self,
        collection_id: i64,
    ) -> Result<Vec<BookFileRow>, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        list_files_by_collection_on(conn, collection_id).await
    }
    pub async fn count_book_authors(&mut self, book_id: i64) -> Result<i64, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        count_book_authors_on(conn, book_id).await
    }
    pub async fn count_book_tags(&mut self, book_id: i64) -> Result<i64, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        count_book_tags_on(conn, book_id).await
    }
    pub async fn identifier_exists(
        &mut self,
        book_id: i64,
        scheme: &str,
        value: &str,
    ) -> Result<bool, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        identifier_exists_on(conn, book_id, scheme, value).await
    }
    pub async fn ensure_field_definition(
        &mut self,
        key: &str,
        label: &str,
        field_type: &str,
        multi: bool,
        owner: &str,
        config_json: &str,
    ) -> Result<i64, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        ensure_field_definition_on(conn, key, label, field_type, multi, owner, config_json).await
    }
    pub async fn has_field_value(
        &mut self,
        book_id: i64,
        field_id: i64,
    ) -> Result<bool, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        has_field_value_on(conn, book_id, field_id).await
    }
    pub async fn insert_field_value(
        &mut self,
        book_id: i64,
        field_id: i64,
        value_json: &str,
    ) -> Result<bool, StorageError> {
        let conn: &mut sqlx::sqlite::SqliteConnection = &mut self.tx;
        insert_field_value_on(conn, book_id, field_id, value_json).await
    }
    pub async fn fill_title_if_empty(
        &mut self,
        book_id: i64,
        title: &str,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE books SET title = ?, updated_at = datetime('now')
             WHERE id = ? AND TRIM(title) = ''",
        )
        .bind(title)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_title_sort_if_empty(
        &mut self,
        book_id: i64,
        title_sort: &str,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE books SET title_sort = ?, updated_at = datetime('now')
             WHERE id = ? AND TRIM(title_sort) = ''",
        )
        .bind(title_sort)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_language_if_empty(
        &mut self,
        book_id: i64,
        value: &str,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE books SET language = ?, updated_at = datetime('now')
             WHERE id = ? AND (language IS NULL OR TRIM(language) = '')",
        )
        .bind(value)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_pubdate_if_empty(
        &mut self,
        book_id: i64,
        value: &str,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE books SET pubdate = ?, updated_at = datetime('now')
             WHERE id = ? AND (pubdate IS NULL OR TRIM(pubdate) = '')",
        )
        .bind(value)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_description_if_empty(
        &mut self,
        book_id: i64,
        value: &str,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE books SET description = ?, updated_at = datetime('now')
             WHERE id = ? AND (description IS NULL OR TRIM(description) = '')",
        )
        .bind(value)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_series_if_empty(
        &mut self,
        book_id: i64,
        series_name: &str,
    ) -> Result<bool, StorageError> {
        let current =
            sqlx::query_scalar::<_, Option<i64>>("SELECT series_id FROM books WHERE id = ?")
                .bind(book_id)
                .fetch_optional(&mut *self.tx)
                .await
                .map_err(db_err)?
                .flatten();
        if current.is_some() {
            return Ok(false);
        }
        let series_id = self.ensure_series(series_name).await?;
        let r = sqlx::query(
            "UPDATE books SET series_id = ?, updated_at = datetime('now')
             WHERE id = ? AND series_id IS NULL",
        )
        .bind(series_id)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_series_index_if_empty(
        &mut self,
        book_id: i64,
        index: f64,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE books SET series_index = ?, updated_at = datetime('now')
             WHERE id = ? AND series_index IS NULL",
        )
        .bind(index)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_publisher_if_empty(
        &mut self,
        book_id: i64,
        publisher_name: &str,
    ) -> Result<bool, StorageError> {
        let current =
            sqlx::query_scalar::<_, Option<i64>>("SELECT publisher_id FROM books WHERE id = ?")
                .bind(book_id)
                .fetch_optional(&mut *self.tx)
                .await
                .map_err(db_err)?
                .flatten();
        if current.is_some() {
            return Ok(false);
        }
        let publisher_id = self.ensure_publisher(publisher_name).await?;
        let r = sqlx::query(
            "UPDATE books SET publisher_id = ?, updated_at = datetime('now')
             WHERE id = ? AND publisher_id IS NULL",
        )
        .bind(publisher_id)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
    pub async fn fill_source_rating_if_null(
        &mut self,
        book_id: i64,
        rating: i64,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE books SET source_rating = ?, updated_at = datetime('now')
             WHERE id = ? AND source_rating IS NULL",
        )
        .bind(rating)
        .bind(book_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
}
