//! Missing files + strict duplicate groups (both filtered in SQL).

use crate::Db;
use crate::db_err;
use crate::{DuplicateFileRow, DuplicateGroup, MissingRow, StorageError};

impl Db {
    /// Missing files in collections the actor may read (hidden books
    /// excluded). Deliberately NOT the search rule's present-file test: a
    /// book whose only file went missing has no present file and would
    /// otherwise appear nowhere — the missing listing is exactly where it
    /// must be found. Filtering is by collection access, in SQL.
    pub async fn list_visible_missing(
        &self,
        user_id: i64,
        is_admin: bool,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<MissingRow>, i64), StorageError> {
        if is_admin {
            let total: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM book_files bf
                 JOIN books b ON b.id = bf.book_id
                 WHERE bf.status = 'missing' AND b.hidden = 0",
            )
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let rows: Vec<MissingRow> = sqlx::query_as(
                "SELECT b.uuid AS book_uuid, b.title,
                        bf.id AS file_id, bf.rel_path_raw, bf.missing_since,
                        c.uuid AS collection_uuid, c.name AS collection_name
                 FROM book_files bf
                 JOIN books b ON b.id = bf.book_id
                 JOIN collections c ON c.id = bf.collection_id
                 WHERE bf.status = 'missing' AND b.hidden = 0
                 ORDER BY b.title_sort, bf.id LIMIT ? OFFSET ?",
            )
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
            Ok((rows, total))
        } else {
            let total: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM book_files bf
                 JOIN books b ON b.id = bf.book_id
                 WHERE bf.status = 'missing' AND b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM collection_access ca
                        WHERE ca.collection_id = bf.collection_id
                          AND ca.user_id = ? AND ca.level IN ('read', 'write'))",
            )
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let rows: Vec<MissingRow> = sqlx::query_as(
                "SELECT b.uuid AS book_uuid, b.title,
                        bf.id AS file_id, bf.rel_path_raw, bf.missing_since,
                        c.uuid AS collection_uuid, c.name AS collection_name
                 FROM book_files bf
                 JOIN books b ON b.id = bf.book_id
                 JOIN collections c ON c.id = bf.collection_id
                 WHERE bf.status = 'missing' AND b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM collection_access ca
                        WHERE ca.collection_id = bf.collection_id
                          AND ca.user_id = ? AND ca.level IN ('read', 'write'))
                 ORDER BY b.title_sort, bf.id LIMIT ? OFFSET ?",
            )
            .bind(user_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
            Ok((rows, total))
        }
    }
    /// Exact-duplicate groups (same full content hash on >=2 `present`
    /// files of non-hidden books), filtered like search (plan section 7):
    /// a group is listed only when *every* present file carrying its hash
    /// sits in a collection the actor may read (admin: all groups). A
    /// cross-collection copy therefore hides the whole group from both
    /// sides rather than leaking the other side's existence through a
    /// partial group. Returns the page of groups plus the post-filter
    /// group total.
    pub async fn list_visible_duplicate_groups(
        &self,
        user_id: i64,
        is_admin: bool,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<DuplicateGroup>, i64), StorageError> {
        let hashes: Vec<String> = if is_admin {
            sqlx::query_scalar(
                "SELECT bf.content_hash FROM book_files bf
                 JOIN books b ON b.id = bf.book_id
                 WHERE bf.status = 'present' AND b.hidden = 0
                   AND bf.content_hash IS NOT NULL AND bf.content_hash <> ''
                 GROUP BY bf.content_hash
                 HAVING COUNT(*) >= 2
                 ORDER BY bf.content_hash",
            )
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?
        } else {
            sqlx::query_scalar(
                "SELECT bf.content_hash FROM book_files bf
                 JOIN books b ON b.id = bf.book_id
                 WHERE bf.status = 'present' AND b.hidden = 0
                   AND bf.content_hash IS NOT NULL AND bf.content_hash <> ''
                 GROUP BY bf.content_hash
                 HAVING COUNT(*) >= 2 AND COUNT(*) = (
                       SELECT COUNT(*) FROM book_files bf2
                         JOIN books b2 ON b2.id = bf2.book_id
                         JOIN collection_access ca ON ca.collection_id = bf2.collection_id
                        WHERE bf2.content_hash = bf.content_hash
                          AND bf2.status = 'present' AND b2.hidden = 0
                          AND ca.user_id = ? AND ca.level IN ('read', 'write'))
                 ORDER BY bf.content_hash",
            )
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?
        };
        let total = hashes.len() as i64;
        let start = offset.max(0) as usize;
        let end = start.saturating_add(limit.max(0) as usize);
        let mut groups = Vec::new();
        for hash in hashes
            .iter()
            .skip(start)
            .take(end - start.min(hashes.len()))
        {
            let files: Vec<DuplicateFileRow> = if is_admin {
                sqlx::query_as(
                    "SELECT b.uuid AS book_uuid, b.title,
                            bf.id AS file_id, bf.rel_path_raw, bf.format,
                            c.uuid AS collection_uuid, c.name AS collection_name
                     FROM book_files bf
                     JOIN books b ON b.id = bf.book_id
                     JOIN collections c ON c.id = bf.collection_id
                     WHERE bf.content_hash = ? AND bf.status = 'present' AND b.hidden = 0
                     ORDER BY b.title_sort, bf.id",
                )
                .bind(hash)
                .fetch_all(&self.pool)
                .await
                .map_err(db_err)?
            } else {
                sqlx::query_as(
                    "SELECT b.uuid AS book_uuid, b.title,
                            bf.id AS file_id, bf.rel_path_raw, bf.format,
                            c.uuid AS collection_uuid, c.name AS collection_name
                     FROM book_files bf
                     JOIN books b ON b.id = bf.book_id
                     JOIN collections c ON c.id = bf.collection_id
                     WHERE bf.content_hash = ? AND bf.status = 'present' AND b.hidden = 0
                       AND EXISTS (SELECT 1 FROM collection_access ca
                                    WHERE ca.collection_id = bf.collection_id
                                      AND ca.user_id = ? AND ca.level IN ('read', 'write'))
                     ORDER BY b.title_sort, bf.id",
                )
                .bind(hash)
                .bind(user_id)
                .fetch_all(&self.pool)
                .await
                .map_err(db_err)?
            };
            let book_count = {
                let mut seen = std::collections::HashSet::new();
                let mut n = 0;
                for f in &files {
                    if seen.insert(f.book_uuid.clone()) {
                        n += 1;
                    }
                }
                n
            };
            groups.push(DuplicateGroup {
                content_hash: hash.clone(),
                book_count,
                files,
            });
        }
        Ok((groups, total))
    }
}
