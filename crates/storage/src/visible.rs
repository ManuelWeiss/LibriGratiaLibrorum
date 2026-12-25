//! Visibility filters: every read is filter-then-pick in SQL.
//!
//! One module on purpose: list/detail/files/cover/in-collection/SSE
//! predicates are all the same authz rule (≥1 `present` file in a
//! readable collection, hidden excluded) applied at different
//! granularities. ~480 lines of mostly-SQL filters that read as one
//! policy — splitting them by endpoint would scatter the rule.

use crate::Db;
use crate::db_err;
use crate::sql_fragments::{
    FIRST_FILE_ADMIN, FIRST_FILE_COLL_ADMIN, FIRST_FILE_COLL_NONADMIN, FIRST_FILE_NONADMIN,
    READING_IN_PROGRESS, VIS_ADMIN, VIS_COLL_ADMIN, VIS_COLL_NONADMIN, VIS_NONADMIN,
    reading_rows_sql, visible_book_rows_sql,
};
use crate::{
    ReadingRow, SearchRow, StorageError, VisibleBookFileRow, VisibleBookRow, VisibleCoverRow,
    VisibleDownloadRow,
};

impl Db {
    /// Attach `(name, sort)` author lists to already-fetched visible
    /// rows with one batch query (no N+1). Books without authors keep
    /// the empty vec from sqlx.
    pub(crate) async fn attach_authors_visible(
        &self,
        rows: &mut [VisibleBookRow],
    ) -> Result<(), StorageError> {
        let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
        let mut map = self.authors_for_books(&ids).await?;
        for r in rows {
            if let Some(authors) = map.remove(&r.id) {
                r.authors = authors;
            }
        }
        Ok(())
    }

    /// Reading-row variant of [`Self::attach_authors_visible`].
    pub(crate) async fn attach_authors_reading(
        &self,
        rows: &mut [ReadingRow],
    ) -> Result<(), StorageError> {
        let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
        let mut map = self.authors_for_books(&ids).await?;
        for r in rows {
            if let Some(authors) = map.remove(&r.id) {
                r.authors = authors;
            }
        }
        Ok(())
    }

    /// Search-row variant of [`Self::attach_authors_visible`]
    /// (keyed by `book_id`).
    pub(crate) async fn attach_authors_search(
        &self,
        rows: &mut [SearchRow],
    ) -> Result<(), StorageError> {
        let ids: Vec<i64> = rows.iter().map(|r| r.book_id).collect();
        let mut map = self.authors_for_books(&ids).await?;
        for r in rows {
            if let Some(authors) = map.remove(&r.book_id) {
                r.authors = authors;
            }
        }
        Ok(())
    }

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
            let mut rows: Vec<VisibleBookRow> =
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
            self.attach_authors_visible(&mut rows).await?;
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
            let mut rows: Vec<VisibleBookRow> =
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
            self.attach_authors_visible(&mut rows).await?;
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
        let mut row: Option<VisibleBookRow> = if is_admin {
            sqlx::query_as(sqlx::AssertSqlSafe(visible_book_rows_sql(
                FIRST_FILE_ADMIN,
                VIS_ADMIN,
                "b.uuid = ? AND b.hidden = 0 AND",
                "",
            )))
            .bind(book_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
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
            .map_err(db_err)?
        };
        if let Some(r) = row.as_mut() {
            self.attach_authors_visible(std::slice::from_mut(r)).await?;
        }
        Ok(row)
    }
    /// Present files of one book that the actor may read (same per-file rule
    /// as the download endpoint), ordered by file id.
    pub async fn visible_book_files(
        &self,
        user_id: i64,
        is_admin: bool,
        book_id: i64,
    ) -> Result<Vec<VisibleBookFileRow>, StorageError> {
        if is_admin {
            sqlx::query_as::<_, VisibleBookFileRow>(
                "SELECT bf.id, bf.format, bf.size, bf.rel_path_raw
                 FROM book_files bf
                 WHERE bf.book_id = ? AND bf.status = 'present'
                 ORDER BY bf.id",
            )
            .bind(book_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
        } else {
            sqlx::query_as::<_, VisibleBookFileRow>(
                "SELECT bf.id, bf.format, bf.size, bf.rel_path_raw
                 FROM book_files bf
                 JOIN collection_access ca ON ca.collection_id = bf.collection_id
                 WHERE bf.book_id = ? AND bf.status = 'present'
                   AND ca.user_id = ? AND ca.level IN ('read', 'write')
                 ORDER BY bf.id",
            )
            .bind(book_id)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
        }
    }
    /// One exact `book_files` row the actor may download: the file must
    /// belong to the (non-hidden) book named by `book_uuid`, be `present`,
    /// and sit in a collection the actor can read. Cross-book `file_id`
    /// values and files in unreadable collections both yield `None`, so a
    /// swapped id is indistinguishable from a nonexistent one (IDOR-safe).
    pub async fn visible_book_file(
        &self,
        user_id: i64,
        is_admin: bool,
        book_uuid: &str,
        file_id: i64,
    ) -> Result<Option<VisibleDownloadRow>, StorageError> {
        if is_admin {
            sqlx::query_as(
                "SELECT bf.id AS file_id, bf.book_id, bf.collection_id,
                        bf.rel_path_raw, bf.rel_path_norm, bf.format, bf.size,
                        c.root_path, c.follow_symlinks, c.backend, c.s3_bucket,
                        c.s3_prefix, c.s3_region, c.s3_endpoint
                 FROM books b
                 JOIN book_files bf ON bf.book_id = b.id
                 JOIN collections c ON c.id = bf.collection_id
                 WHERE b.uuid = ? AND b.hidden = 0 AND bf.id = ?
                   AND bf.status = 'present'",
            )
            .bind(book_uuid)
            .bind(file_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)
        } else {
            sqlx::query_as(
                "SELECT bf.id AS file_id, bf.book_id, bf.collection_id,
                        bf.rel_path_raw, bf.rel_path_norm, bf.format, bf.size,
                        c.root_path, c.follow_symlinks, c.backend, c.s3_bucket,
                        c.s3_prefix, c.s3_region, c.s3_endpoint
                 FROM books b
                 JOIN book_files bf ON bf.book_id = b.id
                 JOIN collections c ON c.id = bf.collection_id
                 WHERE b.uuid = ? AND b.hidden = 0 AND bf.id = ?
                   AND bf.status = 'present'
                   AND EXISTS (SELECT 1 FROM collection_access ca
                                WHERE ca.collection_id = bf.collection_id
                                  AND ca.user_id = ? AND ca.level IN ('read', 'write'))",
            )
            .bind(book_uuid)
            .bind(file_id)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)
        }
    }
    /// Cover of one book the actor may read (matrix §7 cover rule): a
    /// `cover`/`orig` asset whose `source_file_id` names a `present` file
    /// of this book in a collection the actor can read. Assets with no
    /// provenance (`source_file_id IS NULL`) or a provenance file the
    /// caller cannot read yield `None`, even when the book itself is
    /// visible via another file.
    pub async fn visible_book_cover(
        &self,
        user_id: i64,
        is_admin: bool,
        book_uuid: &str,
    ) -> Result<Option<VisibleCoverRow>, StorageError> {
        if is_admin {
            sqlx::query_as(
                "SELECT ba.book_id, ba.path AS asset_path
                 FROM books b
                 JOIN book_assets ba ON ba.book_id = b.id
                 WHERE b.uuid = ? AND b.hidden = 0
                   AND ba.kind = 'cover' AND ba.variant = 'orig'
                   AND ba.source_file_id IS NOT NULL
                   AND EXISTS (SELECT 1 FROM book_files bf
                                WHERE bf.id = ba.source_file_id
                                  AND bf.book_id = b.id AND bf.status = 'present')",
            )
            .bind(book_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)
        } else {
            sqlx::query_as(
                "SELECT ba.book_id, ba.path AS asset_path
                 FROM books b
                 JOIN book_assets ba ON ba.book_id = b.id
                 WHERE b.uuid = ? AND b.hidden = 0
                   AND ba.kind = 'cover' AND ba.variant = 'orig'
                   AND ba.source_file_id IS NOT NULL
                   AND EXISTS (SELECT 1 FROM book_files bf
                                WHERE bf.id = ba.source_file_id
                                  AND bf.book_id = b.id AND bf.status = 'present'
                                  AND EXISTS (SELECT 1 FROM collection_access ca
                                               WHERE ca.collection_id = bf.collection_id
                                                 AND ca.user_id = ?
                                                 AND ca.level IN ('read', 'write')))",
            )
            .bind(book_uuid)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)
        }
    }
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
                 WHERE b.hidden = 0 AND {VIS_COLL_ADMIN}"
            )))
            .bind(collection_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let mut rows: Vec<VisibleBookRow> =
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
            self.attach_authors_visible(&mut rows).await?;
            Ok((rows, total))
        } else {
            let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM books b
                 WHERE b.hidden = 0 AND {VIS_COLL_NONADMIN}"
            )))
            .bind(collection_id)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let mut rows: Vec<VisibleBookRow> =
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
            self.attach_authors_visible(&mut rows).await?;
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

    /// Continue Reading: the caller's in-progress books (>=1 `present`
    /// file in a readable collection; hidden excluded), ordered
    /// most-recently-read first. "In progress" = the stored position
    /// parses to a percent that is not finished (a corrupt blob
    /// parses to no percent and is excluded, exactly like
    /// `parse_progress`). Returns the page plus the post-filter total.
    pub async fn list_reading(
        &self,
        user_id: i64,
        is_admin: bool,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<ReadingRow>, i64), StorageError> {
        let order = format!(
            "\n                 {READING_IN_PROGRESS}
                 ORDER BY ubs.updated_at DESC, b.id LIMIT ? OFFSET ?"
        );
        if is_admin {
            let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM books b
                 JOIN user_book_state ubs ON ubs.book_id = b.id AND ubs.user_id = ?
                 WHERE b.hidden = 0 AND {VIS_ADMIN}
                 {READING_IN_PROGRESS}",
            )))
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let mut rows: Vec<ReadingRow> = sqlx::query_as(sqlx::AssertSqlSafe(reading_rows_sql(
                FIRST_FILE_ADMIN,
                VIS_ADMIN,
                &order,
            )))
            .bind(user_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
            self.attach_authors_reading(&mut rows).await?;
            Ok((rows, total))
        } else {
            let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM books b
                 JOIN user_book_state ubs ON ubs.book_id = b.id AND ubs.user_id = ?
                 WHERE b.hidden = 0 AND {VIS_NONADMIN}
                 {READING_IN_PROGRESS}",
            )))
            .bind(user_id)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let mut rows: Vec<ReadingRow> = sqlx::query_as(sqlx::AssertSqlSafe(reading_rows_sql(
                FIRST_FILE_NONADMIN,
                VIS_NONADMIN,
                &order,
            )))
            .bind(user_id)
            .bind(user_id)
            .bind(user_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
            self.attach_authors_reading(&mut rows).await?;
            Ok((rows, total))
        }
    }
}
