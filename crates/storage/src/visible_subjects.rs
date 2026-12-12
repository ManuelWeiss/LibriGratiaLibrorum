//! SSE subject predicates: readable collection, visible book, visible file subject.

use crate::Db;
use crate::StorageError;
use crate::db_err;

impl Db {
    /// True when the actor may read the collection (SSE filter for
    /// collection-scoped outbox topics). Admins: the collection exists.
    /// Others: a `read`/`write` row in `collection_access`.
    pub async fn is_collection_readable(
        &self,
        user_id: i64,
        is_admin: bool,
        collection_id: i64,
    ) -> Result<bool, StorageError> {
        if is_admin {
            let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM collections WHERE id = ?")
                .bind(collection_id)
                .fetch_one(&self.pool)
                .await
                .map_err(db_err)?;
            Ok(n > 0)
        } else {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM collection_access
                  WHERE collection_id = ? AND user_id = ?
                    AND level IN ('read', 'write')",
            )
            .bind(collection_id)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            Ok(n > 0)
        }
    }
    /// True when the book row named by `book_id` is visible to the actor
    /// under the list rule (≥1 `present` file in a readable collection;
    /// hidden excluded). SSE filter for `book.created`.
    pub async fn is_book_visible_by_id(
        &self,
        user_id: i64,
        is_admin: bool,
        book_id: i64,
    ) -> Result<bool, StorageError> {
        if is_admin {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM books b
                  WHERE b.id = ? AND b.hidden = 0 AND EXISTS (
                        SELECT 1 FROM book_files bf
                         WHERE bf.book_id = b.id AND bf.status = 'present')",
            )
            .bind(book_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            Ok(n > 0)
        } else {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM books b
                  WHERE b.id = ? AND b.hidden = 0 AND EXISTS (
                        SELECT 1 FROM book_files bf
                          JOIN collection_access ca ON ca.collection_id = bf.collection_id
                         WHERE bf.book_id = b.id AND bf.status = 'present'
                           AND ca.user_id = ? AND ca.level IN ('read', 'write'))",
            )
            .bind(book_id)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            Ok(n > 0)
        }
    }
    /// True when a `file.*` outbox event about `file_id` may be delivered
    /// to the actor: the book is not hidden and the file's own collection
    /// is readable. Deliberately status-agnostic (unlike
    /// [`Self::visible_book_file`]): a `file.missing` event must still
    /// reach a reader of that collection even though the book may no
    /// longer satisfy the present-file list rule.
    pub async fn file_subject_visible(
        &self,
        user_id: i64,
        is_admin: bool,
        file_id: i64,
    ) -> Result<bool, StorageError> {
        if is_admin {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM book_files bf
                  JOIN books b ON b.id = bf.book_id
                  WHERE bf.id = ? AND b.hidden = 0",
            )
            .bind(file_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            Ok(n > 0)
        } else {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM book_files bf
                  JOIN books b ON b.id = bf.book_id
                  WHERE bf.id = ? AND b.hidden = 0 AND EXISTS (
                        SELECT 1 FROM collection_access ca
                         WHERE ca.collection_id = bf.collection_id
                           AND ca.user_id = ? AND ca.level IN ('read', 'write'))",
            )
            .bind(file_id)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            Ok(n > 0)
        }
    }
}
