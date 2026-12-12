//! `Tx` single-connection transaction wrapper + shelf batch membership.

use crate::Db;
use crate::db_err;
use crate::{ShelfBookAdd, StorageError};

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
}
