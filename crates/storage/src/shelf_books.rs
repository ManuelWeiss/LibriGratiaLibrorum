//! Shelf membership writes: single add, batch add, remove, delete.

use crate::Db;
use crate::db_err;
use crate::sql_fragments::{
    FIRST_FILE_ADMIN, FIRST_FILE_NONADMIN, VIS_ADMIN, VIS_NONADMIN, visible_shelf_book_rows_sql,
};
use crate::{ShelfBookAdd, StorageError, VisibleBookRow};

impl Db {
    /// Visible books on an owned shelf, in shelf order. `None` when the
    /// shelf is not the caller's (or does not exist): callers answer
    /// both identically (404, never 403).
    pub async fn visible_shelf_books(
        &self,
        user_id: i64,
        is_admin: bool,
        shelf_uuid: &str,
    ) -> Result<Option<Vec<VisibleBookRow>>, StorageError> {
        let shelf_id: Option<i64> =
            sqlx::query_scalar("SELECT id FROM shelves WHERE uuid = ? AND user_id = ?")
                .bind(shelf_uuid)
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(db_err)?;
        let Some(shelf_id) = shelf_id else {
            return Ok(None);
        };
        let mut rows: Vec<VisibleBookRow> = if is_admin {
            sqlx::query_as(sqlx::AssertSqlSafe(visible_shelf_book_rows_sql(
                FIRST_FILE_ADMIN,
                VIS_ADMIN,
                "\n                 ORDER BY sb.position, b.title_sort, b.id",
            )))
            .bind(shelf_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?
        } else {
            sqlx::query_as(sqlx::AssertSqlSafe(visible_shelf_book_rows_sql(
                FIRST_FILE_NONADMIN,
                VIS_NONADMIN,
                "\n                 ORDER BY sb.position, b.title_sort, b.id",
            )))
            .bind(user_id)
            .bind(shelf_id)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?
        };
        self.attach_authors_visible(&mut rows).await?;
        Ok(Some(rows))
    }
    /// Add a visible book to an owned shelf (idempotent). Routes
    /// through the transactional batch path (one-element slice), so the
    /// insert and its `shelf.book_added` outbox event commit together.
    /// The two failure outcomes are returned distinctly here but
    /// callers must answer both with the identical 404 (no existence
    /// oracle).
    pub async fn add_book_to_shelf(
        &self,
        user_id: i64,
        is_admin: bool,
        shelf_uuid: &str,
        book_uuid: &str,
    ) -> Result<ShelfBookAdd, StorageError> {
        self.add_books_to_shelf(user_id, is_admin, shelf_uuid, &[book_uuid.to_string()])
            .await
    }
    /// Add several visible books to an owned shelf, all-or-nothing in a
    /// single transaction (idempotent: already-present books are no-ops).
    /// The shelf check runs first; then every `book_uuid` must resolve to
    /// a visible book under the same rule as [`Self::visible_book_detail`]
    /// (≥1 `present` file in a readable collection; hidden excluded;
    /// admins see all present books). If any uuid is invisible or
    /// nonexistent, the transaction is dropped without committing, so
    /// zero rows are written. The outcomes are returned distinctly here
    /// but callers must answer them distinctly too: shelf misses are the
    /// identical 404 and book misses are the generic 422 (bulk-edit
    /// semantics, never naming the failing uuid).
    pub async fn add_books_to_shelf(
        &self,
        user_id: i64,
        is_admin: bool,
        shelf_uuid: &str,
        book_uuids: &[String],
    ) -> Result<ShelfBookAdd, StorageError> {
        let mut tx = self.transaction().await?;
        match tx
            .add_shelf_books(user_id, is_admin, shelf_uuid, book_uuids)
            .await?
        {
            ShelfBookAdd::Added => {
                tx.commit().await?;
                Ok(ShelfBookAdd::Added)
            }
            // Uncommitted: dropping the tx rolls back, so a rejected
            // batch cannot leave partial rows behind.
            other => Ok(other),
        }
    }
    /// Remove a book from an owned shelf. Idempotent and oracle-free:
    /// returns false only when the shelf is not the caller's; removing
    /// a book that is not on the shelf (or does not exist at all) still
    /// succeeds, so the response cannot probe invisible books. An
    /// actual removal emits `shelf.book_removed` in the same
    /// transaction; removing an absent book emits nothing.
    pub async fn remove_book_from_shelf(
        &self,
        user_id: i64,
        shelf_uuid: &str,
        book_uuid: &str,
    ) -> Result<bool, StorageError> {
        let mut tx = self.transaction().await?;
        let ok = tx.remove_shelf_book(user_id, shelf_uuid, book_uuid).await?;
        tx.commit().await?;
        Ok(ok)
    }
    /// Delete an owned shelf (shelf_books cascade) and emit
    /// `shelf.removed` in the same transaction. False when the shelf
    /// is not the caller's or does not exist.
    pub async fn delete_shelf(&self, user_id: i64, shelf_uuid: &str) -> Result<bool, StorageError> {
        let mut tx = self.transaction().await?;
        let ok = tx.delete_shelf(user_id, shelf_uuid).await?;
        tx.commit().await?;
        Ok(ok)
    }
}
