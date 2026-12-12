//! Per-collection visible books + OPDS per-file links (in-collection narrowing).

use crate::Db;
use crate::db_err;
use crate::sql_fragments::{
    FIRST_FILE_COLL_ADMIN, FIRST_FILE_COLL_NONADMIN, VIS_COLL_ADMIN, VIS_COLL_NONADMIN,
    visible_book_rows_sql,
};
use crate::{StorageError, VisibleBookFileRow, VisibleBookRow};

impl Db {
    /// Visible books that hold ≥1 `present` file in one named collection
    /// (OPDS acquisition feed). Same rule as [`Self::list_visible_books`]
    /// (hidden excluded; non-admin requires `read`/`write` on that
    /// collection), narrowed to `collection_id`. Callers must have already
    /// established that the collection itself is visible; the query still
    /// enforces readability so it cannot be used as a backdoor. Returns the
    /// page plus the post-filter total for that collection.
    pub async fn list_visible_books_in_collection(
        &self,
        user_id: i64,
        is_admin: bool,
        collection_id: i64,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<VisibleBookRow>, i64), StorageError> {
        if is_admin {
            let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM books b
                 WHERE b.hidden = 0 AND {VIS_COLL_ADMIN}",
            )))
            .bind(collection_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let rows: Vec<VisibleBookRow> =
                sqlx::query_as(sqlx::AssertSqlSafe(visible_book_rows_sql(
                    FIRST_FILE_COLL_ADMIN,
                    VIS_COLL_ADMIN,
                    "b.hidden = 0 AND",
                    "\n                 ORDER BY b.title_sort, b.id LIMIT ? OFFSET ?",
                )))
                .bind(collection_id)
                .bind(collection_id)
                .bind(limit)
                .bind(offset)
                .fetch_all(&self.pool)
                .await
                .map_err(db_err)?;
            Ok((rows, total))
        } else {
            let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM books b
                 WHERE b.hidden = 0 AND {VIS_COLL_NONADMIN}",
            )))
            .bind(collection_id)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let rows: Vec<VisibleBookRow> =
                sqlx::query_as(sqlx::AssertSqlSafe(visible_book_rows_sql(
                    FIRST_FILE_COLL_NONADMIN,
                    VIS_COLL_NONADMIN,
                    "b.hidden = 0 AND",
                    "\n                 ORDER BY b.title_sort, b.id LIMIT ? OFFSET ?",
                )))
                .bind(collection_id)
                .bind(user_id)
                .bind(collection_id)
                .bind(user_id)
                .bind(limit)
                .bind(offset)
                .fetch_all(&self.pool)
                .await
                .map_err(db_err)?;
            Ok((rows, total))
        }
    }
    /// Present files of one book that the actor may read *within one
    /// collection* (OPDS entry links). Same per-file rule as
    /// [`Self::visible_book_files`], narrowed to `collection_id`, so an
    /// acquisition entry links only files the download handler would
    /// serve for this caller from this collection.
    pub async fn visible_book_files_in_collection(
        &self,
        user_id: i64,
        is_admin: bool,
        book_id: i64,
        collection_id: i64,
    ) -> Result<Vec<VisibleBookFileRow>, StorageError> {
        if is_admin {
            sqlx::query_as::<_, VisibleBookFileRow>(
                "SELECT bf.id, bf.format, bf.size, bf.rel_path_raw
                 FROM book_files bf
                 WHERE bf.book_id = ? AND bf.collection_id = ? AND bf.status = 'present'
                 ORDER BY bf.id",
            )
            .bind(book_id)
            .bind(collection_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
        } else {
            sqlx::query_as::<_, VisibleBookFileRow>(
                "SELECT bf.id, bf.format, bf.size, bf.rel_path_raw
                 FROM book_files bf
                 JOIN collection_access ca ON ca.collection_id = bf.collection_id
                 WHERE bf.book_id = ? AND bf.collection_id = ? AND bf.status = 'present'
                   AND ca.user_id = ? AND ca.level IN ('read', 'write')
                 ORDER BY bf.id",
            )
            .bind(book_id)
            .bind(collection_id)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
        }
    }
}
