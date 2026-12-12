//! Visible book list / detail (filter-before-pick, post-filter totals).

use crate::Db;
use crate::db_err;
use crate::sql_fragments::{
    FIRST_FILE_ADMIN, FIRST_FILE_NONADMIN, VIS_ADMIN, VIS_NONADMIN, visible_book_rows_sql,
};
use crate::{StorageError, VisibleBookRow};

impl Db {
    /// Book list visible to the actor: ≥1 `present` file in a readable
    /// collection, checked with `EXISTS` in SQL (file-level authz, plan
    /// section 7). Returns the page plus the post-filter total count.
    /// Hidden books are never listed.
    pub async fn list_visible_books(
        &self,
        user_id: i64,
        is_admin: bool,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<VisibleBookRow>, i64), StorageError> {
        if is_admin {
            let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM books b
                 WHERE b.hidden = 0 AND {VIS_ADMIN}",
            )))
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let rows: Vec<VisibleBookRow> =
                sqlx::query_as(sqlx::AssertSqlSafe(visible_book_rows_sql(
                    FIRST_FILE_ADMIN,
                    VIS_ADMIN,
                    "b.hidden = 0 AND",
                    "\n                 ORDER BY b.title_sort, b.id LIMIT ? OFFSET ?",
                )))
                .bind(limit)
                .bind(offset)
                .fetch_all(&self.pool)
                .await
                .map_err(db_err)?;
            Ok((rows, total))
        } else {
            let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM books b
                 WHERE b.hidden = 0 AND {VIS_NONADMIN}",
            )))
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let rows: Vec<VisibleBookRow> =
                sqlx::query_as(sqlx::AssertSqlSafe(visible_book_rows_sql(
                    FIRST_FILE_NONADMIN,
                    VIS_NONADMIN,
                    "b.hidden = 0 AND",
                    "\n                 ORDER BY b.title_sort, b.id LIMIT ? OFFSET ?",
                )))
                .bind(user_id)
                .bind(user_id)
                .bind(limit)
                .bind(offset)
                .fetch_all(&self.pool)
                .await
                .map_err(db_err)?;
            Ok((rows, total))
        }
    }
    /// Book detail visible to the actor: same rule as [`Self::list_visible_books`]
    /// (≥1 `present` file in a readable collection; hidden excluded), narrowed
    /// to one `uuid`. `None` means invisible *or* nonexistent — callers must
    /// answer both identically (404, never 403).
    pub async fn visible_book_detail(
        &self,
        user_id: i64,
        is_admin: bool,
        book_uuid: &str,
    ) -> Result<Option<VisibleBookRow>, StorageError> {
        if is_admin {
            sqlx::query_as(sqlx::AssertSqlSafe(visible_book_rows_sql(
                FIRST_FILE_ADMIN,
                VIS_ADMIN,
                "b.uuid = ? AND b.hidden = 0 AND",
                "",
            )))
            .bind(book_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)
        } else {
            sqlx::query_as(sqlx::AssertSqlSafe(visible_book_rows_sql(
                FIRST_FILE_NONADMIN,
                VIS_NONADMIN,
                "b.uuid = ? AND b.hidden = 0 AND",
                "",
            )))
            .bind(user_id)
            .bind(book_uuid)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)
        }
    }
}
