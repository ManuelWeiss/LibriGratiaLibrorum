//! Transactional shelf mutations: create / delete / book add / book
//! remove, each landing its `shelf.*` outbox event in the same
//! transaction as the change (the edit/bulk-edit `outbox_emit` style).
//!
//! Shelves are own-only (the stored `shared` flag grants nothing —
//! there is no shelf-share table), so every payload carries
//! `owner_user_id`: the SSE filter in `crates/server/src/events_filter.rs`
//! delivers an event only to the shelf owner, including `shelf.removed`
//! where the payload is the only place the owner id survives the delete.
//! Idempotent no-ops (re-adding a present book, re-removing an absent
//! one) mutate nothing and emit nothing — no fake change fans out.

use crate::Tx;
use crate::db_err;
use crate::{ShelfBookAdd, ShelfRow, StorageError, new_uuid};

impl<'c> Tx<'c> {
    /// Insert an owned shelf and emit `shelf.created` atomically. The
    /// row is read back on this connection, so the caller returns
    /// exactly what committed.
    pub async fn create_shelf(
        &mut self,
        user_id: i64,
        name: &str,
        shared: bool,
    ) -> Result<ShelfRow, StorageError> {
        let uuid = new_uuid();
        sqlx::query("INSERT INTO shelves (uuid, user_id, name, shared) VALUES (?, ?, ?, ?)")
            .bind(&uuid)
            .bind(user_id)
            .bind(name)
            .bind(shared)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        let payload = serde_json::json!({
            "shelf_uuid": uuid,
            "shelf_name": name,
            "owner_user_id": user_id,
        })
        .to_string();
        self.outbox_emit("shelf.created", &payload).await?;
        sqlx::query_as::<_, ShelfRow>("SELECT * FROM shelves WHERE uuid = ?")
            .bind(uuid)
            .fetch_one(&mut *self.tx)
            .await
            .map_err(db_err)
    }

    /// Delete an owned shelf (memberships cascade) and emit
    /// `shelf.removed` atomically. The payload is built from the
    /// pre-delete row, since after the delete there is nothing to look
    /// up. False when the shelf is not the caller's or does not exist.
    pub async fn delete_shelf(
        &mut self,
        user_id: i64,
        shelf_uuid: &str,
    ) -> Result<bool, StorageError> {
        let row: Option<(String, String)> =
            sqlx::query_as("SELECT uuid, name FROM shelves WHERE uuid = ? AND user_id = ?")
                .bind(shelf_uuid)
                .bind(user_id)
                .fetch_optional(&mut *self.tx)
                .await
                .map_err(db_err)?;
        let Some((uuid, name)) = row else {
            return Ok(false);
        };
        sqlx::query("DELETE FROM shelves WHERE uuid = ? AND user_id = ?")
            .bind(&uuid)
            .bind(user_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        let payload = serde_json::json!({
            "shelf_uuid": uuid,
            "shelf_name": name,
            "owner_user_id": user_id,
        })
        .to_string();
        self.outbox_emit("shelf.removed", &payload).await?;
        Ok(true)
    }

    /// Remove a book from an owned shelf and emit `shelf.book_removed`
    /// atomically — only when a membership row actually went away.
    /// Re-removing a non-member is still `true` (idempotent,
    /// oracle-free) but emits nothing.
    pub async fn remove_shelf_book(
        &mut self,
        user_id: i64,
        shelf_uuid: &str,
        book_uuid: &str,
    ) -> Result<bool, StorageError> {
        let row: Option<(i64, String)> =
            sqlx::query_as("SELECT id, name FROM shelves WHERE uuid = ? AND user_id = ?")
                .bind(shelf_uuid)
                .bind(user_id)
                .fetch_optional(&mut *self.tx)
                .await
                .map_err(db_err)?;
        let Some((shelf_id, shelf_name)) = row else {
            return Ok(false);
        };
        let r = sqlx::query(
            "DELETE FROM shelf_books
             WHERE shelf_id = ? AND book_id = (SELECT id FROM books WHERE uuid = ?)",
        )
        .bind(shelf_id)
        .bind(book_uuid)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        if r.rows_affected() == 1 {
            let payload = serde_json::json!({
                "shelf_uuid": shelf_uuid,
                "shelf_name": shelf_name,
                "book_uuid": book_uuid,
                "owner_user_id": user_id,
            })
            .to_string();
            self.outbox_emit("shelf.book_removed", &payload).await?;
        }
        Ok(true)
    }

    /// Batch shelf insert inside this transaction. Checks and inserts
    /// run on the same connection; the caller commits only on
    /// [`ShelfBookAdd::Added`], so any other outcome rolls back with
    /// zero writes. Every book is resolved before any insert, so a
    /// single invisible/nonexistent uuid rejects the whole batch
    /// without partial rows even before rollback. Each newly inserted
    /// membership emits one `shelf.book_added` atomically with its row;
    /// re-adding a present book is a no-op and emits nothing.
    pub async fn add_shelf_books(
        &mut self,
        user_id: i64,
        is_admin: bool,
        shelf_uuid: &str,
        book_uuids: &[String],
    ) -> Result<ShelfBookAdd, StorageError> {
        let shelf: Option<(i64, String)> =
            sqlx::query_as("SELECT id, name FROM shelves WHERE uuid = ? AND user_id = ?")
                .bind(shelf_uuid)
                .bind(user_id)
                .fetch_optional(&mut *self.tx)
                .await
                .map_err(db_err)?;
        let Some((shelf_id, shelf_name)) = shelf else {
            return Ok(ShelfBookAdd::ShelfNotFound);
        };
        let mut pairs: Vec<(i64, String)> = Vec::with_capacity(book_uuids.len());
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
            pairs.push((book_id, book_uuid.clone()));
        }
        for (book_id, book_uuid) in &pairs {
            let r = sqlx::query(
                "INSERT OR IGNORE INTO shelf_books (shelf_id, book_id, position)
                 SELECT ?, ?, COALESCE((SELECT MAX(position) FROM shelf_books WHERE shelf_id = ?), -1) + 1",
            )
            .bind(shelf_id)
            .bind(book_id)
            .bind(shelf_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
            if r.rows_affected() == 1 {
                let payload = serde_json::json!({
                    "shelf_uuid": shelf_uuid,
                    "shelf_name": shelf_name,
                    "book_uuid": book_uuid,
                    "owner_user_id": user_id,
                })
                .to_string();
                self.outbox_emit("shelf.book_added", &payload).await?;
            }
        }
        Ok(ShelfBookAdd::Added)
    }
}
