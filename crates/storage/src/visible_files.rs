//! Per-file visibility: files, single file, cover (same rule as detail).

use crate::Db;
use crate::db_err;
use crate::{StorageError, VisibleBookFileRow, VisibleCoverRow, VisibleDownloadRow};

impl Db {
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
                        c.root_path, c.follow_symlinks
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
                        c.root_path, c.follow_symlinks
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
}
