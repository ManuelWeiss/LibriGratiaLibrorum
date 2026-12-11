//! SQLite repositories + embedded migrations.
//!
//! Every connection enforces `foreign_keys=ON`, WAL, and a busy timeout.
//! [`Db::open`] verifies FK enforcement and fails closed if it is off.

use lgl_core::{Book, BookFile, Collection, CollectionMode, FileFormat, FileStatus};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};
use sqlx::{FromRow, SqlitePool};
use std::path::Path;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Db(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("corrupt row: {0}")]
    Corrupt(String),
}

fn db_err(e: sqlx::Error) -> StorageError {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => {
            StorageError::Conflict(d.message().to_string())
        }
        sqlx::Error::RowNotFound => StorageError::NotFound(e.to_string()),
        _ => StorageError::Db(e.to_string()),
    }
}

pub fn new_uuid() -> String {
    uuid::Uuid::now_v7().to_string()
}

#[derive(Debug, Clone)]
pub struct Db {
    pool: SqlitePool,
}

impl Db {
    pub async fn open(path: &Path) -> Result<Self, StorageError> {
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePool::connect_with(opts).await.map_err(db_err)?;
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .map_err(|e| StorageError::Db(e.to_string()))?;
        // Fail closed: no silent FK-less operation.
        let fk: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(&pool)
            .await
            .map_err(db_err)?;
        if fk != 1 {
            return Err(StorageError::Db(
                "foreign_keys pragma not enforced".to_string(),
            ));
        }
        // Backfill shelf uuids predating migration 0004 (v7 uuids cannot
        // be minted in SQL). Idempotent: only NULL rows are touched.
        let unuuided: Vec<i64> = sqlx::query_scalar("SELECT id FROM shelves WHERE uuid IS NULL")
            .fetch_all(&pool)
            .await
            .map_err(db_err)?;
        for id in unuuided {
            sqlx::query("UPDATE shelves SET uuid = ? WHERE id = ?")
                .bind(new_uuid())
                .bind(id)
                .execute(&pool)
                .await
                .map_err(db_err)?;
        }
        Ok(Self { pool })
    }

    /// Open an existing database read-only (readiness probes).
    ///
    /// Never creates the file and never runs migrations. Fails when the
    /// file is missing instead of creating it.
    pub async fn open_read_only(path: &Path) -> Result<Self, StorageError> {
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(false)
            .read_only(true)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePool::connect_with(opts).await.map_err(db_err)?;
        // Fail closed: no silent FK-less operation.
        let fk: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(&pool)
            .await
            .map_err(db_err)?;
        if fk != 1 {
            return Err(StorageError::Db(
                "foreign_keys pragma not enforced".to_string(),
            ));
        }
        Ok(Self { pool })
    }

    pub async fn checkpoint(&self) -> Result<(), StorageError> {
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub async fn integrity_check(&self) -> Result<String, StorageError> {
        let rows: Vec<(String,)> = sqlx::query_as("PRAGMA integrity_check")
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(rows.into_iter().map(|(s,)| s).collect::<Vec<_>>().join(";"))
    }

    // ---- collections ----

    pub async fn create_collection(
        &self,
        name: &str,
        root_path: &str,
        mode: CollectionMode,
        follow_symlinks: bool,
        owner: Option<&str>,
    ) -> Result<CollectionRow, StorageError> {
        let mode_s = match mode {
            CollectionMode::Readonly => "readonly",
            CollectionMode::Managed => "managed",
        };
        let uuid = new_uuid();
        sqlx::query(
            "INSERT INTO collections (uuid, name, root_path, mode, follow_symlinks, owner_user_id)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&uuid)
        .bind(name)
        .bind(root_path)
        .bind(mode_s)
        .bind(follow_symlinks)
        .bind(owner)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        self.get_collection_by_name(name).await
    }

    pub async fn get_collection_by_name(&self, name: &str) -> Result<CollectionRow, StorageError> {
        sqlx::query_as::<_, CollectionRow>("SELECT * FROM collections WHERE name = ?")
            .bind(name)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("collection {name}")))
    }

    pub async fn get_collection(&self, id: i64) -> Result<CollectionRow, StorageError> {
        sqlx::query_as::<_, CollectionRow>("SELECT * FROM collections WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("collection id {id}")))
    }

    pub async fn list_collections(&self) -> Result<Vec<CollectionRow>, StorageError> {
        sqlx::query_as::<_, CollectionRow>("SELECT * FROM collections ORDER BY name")
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
    }

    pub async fn user_collection_ids(
        &self,
        user_id: i64,
    ) -> Result<Vec<(i64, String)>, StorageError> {
        sqlx::query_as::<_, (i64, String)>(
            "SELECT collection_id, level FROM collection_access WHERE user_id = ?",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }

    /// Collections the actor may read, with the access level and a
    /// post-filter book count (present files in that collection only).
    /// Admins see every collection as `write`; other users see only rows
    /// in `collection_access`. Filtering is in SQL.
    pub async fn visible_collections(
        &self,
        user_id: i64,
        is_admin: bool,
    ) -> Result<Vec<VisibleCollection>, StorageError> {
        if is_admin {
            sqlx::query_as::<_, VisibleCollection>(
                "SELECT c.id, c.uuid, c.name, c.root_path, c.mode, c.follow_symlinks,
                        c.scan_interval_secs, c.settings_json, c.owner_user_id,
                        c.created_at,
                        'write' AS level,
                        (SELECT COUNT(DISTINCT bf.book_id)
                           FROM book_files bf
                          WHERE bf.collection_id = c.id AND bf.status = 'present') AS book_count
                 FROM collections c ORDER BY c.name",
            )
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
        } else {
            sqlx::query_as::<_, VisibleCollection>(
                "SELECT c.id, c.uuid, c.name, c.root_path, c.mode, c.follow_symlinks,
                        c.scan_interval_secs, c.settings_json, c.owner_user_id,
                        c.created_at,
                        ca.level AS level,
                        (SELECT COUNT(DISTINCT bf.book_id)
                           FROM book_files bf
                          WHERE bf.collection_id = c.id AND bf.status = 'present') AS book_count
                 FROM collections c
                 JOIN collection_access ca ON ca.collection_id = c.id
                 WHERE ca.user_id = ? AND ca.level IN ('read', 'write')
                 ORDER BY c.name",
            )
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
        }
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
            let total: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM books b
                 WHERE b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                        WHERE bf.book_id = b.id AND bf.status = 'present')",
            )
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let rows: Vec<VisibleBookRow> = sqlx::query_as(
                "SELECT b.id, b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        (SELECT GROUP_CONCAT(a.name, ', ')
                           FROM book_authors ba JOIN authors a ON a.id = ba.author_id
                          WHERE ba.book_id = b.id) AS authors,
                        (SELECT bf2.rel_path_raw FROM book_files bf2
                          WHERE bf2.book_id = b.id AND bf2.status = 'present'
                          ORDER BY bf2.id LIMIT 1) AS first_file_rel_path_raw
                 FROM books b
                 LEFT JOIN series s ON s.id = b.series_id
                 LEFT JOIN publishers p ON p.id = b.publisher_id
                 WHERE b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                        WHERE bf.book_id = b.id AND bf.status = 'present')
                 ORDER BY b.title_sort, b.id LIMIT ? OFFSET ?",
            )
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
            Ok((rows, total))
        } else {
            let total: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM books b
                 WHERE b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                         JOIN collection_access ca ON ca.collection_id = bf.collection_id
                        WHERE bf.book_id = b.id AND bf.status = 'present'
                          AND ca.user_id = ? AND ca.level IN ('read', 'write'))",
            )
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let rows: Vec<VisibleBookRow> = sqlx::query_as(
                "SELECT b.id, b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        (SELECT GROUP_CONCAT(a.name, ', ')
                           FROM book_authors ba JOIN authors a ON a.id = ba.author_id
                          WHERE ba.book_id = b.id) AS authors,
                        (SELECT bf2.rel_path_raw FROM book_files bf2
                           JOIN collection_access ca2 ON ca2.collection_id = bf2.collection_id
                          WHERE bf2.book_id = b.id AND bf2.status = 'present'
                            AND ca2.user_id = ? AND ca2.level IN ('read', 'write')
                          ORDER BY bf2.id LIMIT 1) AS first_file_rel_path_raw
                 FROM books b
                 LEFT JOIN series s ON s.id = b.series_id
                 LEFT JOIN publishers p ON p.id = b.publisher_id
                 WHERE b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                         JOIN collection_access ca ON ca.collection_id = bf.collection_id
                        WHERE bf.book_id = b.id AND bf.status = 'present'
                          AND ca.user_id = ? AND ca.level IN ('read', 'write'))
                 ORDER BY b.title_sort, b.id LIMIT ? OFFSET ?",
            )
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
            sqlx::query_as(
                "SELECT b.id, b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        (SELECT GROUP_CONCAT(a.name, ', ')
                           FROM book_authors ba JOIN authors a ON a.id = ba.author_id
                          WHERE ba.book_id = b.id) AS authors,
                        (SELECT bf2.rel_path_raw FROM book_files bf2
                          WHERE bf2.book_id = b.id AND bf2.status = 'present'
                          ORDER BY bf2.id LIMIT 1) AS first_file_rel_path_raw
                 FROM books b
                 LEFT JOIN series s ON s.id = b.series_id
                 LEFT JOIN publishers p ON p.id = b.publisher_id
                 WHERE b.uuid = ? AND b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                        WHERE bf.book_id = b.id AND bf.status = 'present')",
            )
            .bind(book_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)
        } else {
            sqlx::query_as(
                "SELECT b.id, b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        (SELECT GROUP_CONCAT(a.name, ', ')
                           FROM book_authors ba JOIN authors a ON a.id = ba.author_id
                          WHERE ba.book_id = b.id) AS authors,
                        (SELECT bf2.rel_path_raw FROM book_files bf2
                           JOIN collection_access ca2 ON ca2.collection_id = bf2.collection_id
                          WHERE bf2.book_id = b.id AND bf2.status = 'present'
                            AND ca2.user_id = ? AND ca2.level IN ('read', 'write')
                          ORDER BY bf2.id LIMIT 1) AS first_file_rel_path_raw
                 FROM books b
                 LEFT JOIN series s ON s.id = b.series_id
                 LEFT JOIN publishers p ON p.id = b.publisher_id
                 WHERE b.uuid = ? AND b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                         JOIN collection_access ca ON ca.collection_id = bf.collection_id
                        WHERE bf.book_id = b.id AND bf.status = 'present'
                          AND ca.user_id = ? AND ca.level IN ('read', 'write'))",
            )
            .bind(user_id)
            .bind(book_uuid)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)
        }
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
            let total: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM books b
                 WHERE b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                        WHERE bf.book_id = b.id AND bf.collection_id = ?
                          AND bf.status = 'present')",
            )
            .bind(collection_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let rows: Vec<VisibleBookRow> = sqlx::query_as(
                "SELECT b.id, b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        (SELECT GROUP_CONCAT(a.name, ', ')
                           FROM book_authors ba JOIN authors a ON a.id = ba.author_id
                          WHERE ba.book_id = b.id) AS authors,
                        (SELECT bf2.rel_path_raw FROM book_files bf2
                          WHERE bf2.book_id = b.id AND bf2.collection_id = ?
                            AND bf2.status = 'present'
                          ORDER BY bf2.id LIMIT 1) AS first_file_rel_path_raw
                 FROM books b
                 LEFT JOIN series s ON s.id = b.series_id
                 LEFT JOIN publishers p ON p.id = b.publisher_id
                 WHERE b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                        WHERE bf.book_id = b.id AND bf.collection_id = ?
                          AND bf.status = 'present')
                 ORDER BY b.title_sort, b.id LIMIT ? OFFSET ?",
            )
            .bind(collection_id)
            .bind(collection_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
            Ok((rows, total))
        } else {
            let total: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM books b
                 WHERE b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                         JOIN collection_access ca ON ca.collection_id = bf.collection_id
                        WHERE bf.book_id = b.id AND bf.collection_id = ?
                          AND bf.status = 'present'
                          AND ca.user_id = ? AND ca.level IN ('read', 'write'))",
            )
            .bind(collection_id)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let rows: Vec<VisibleBookRow> = sqlx::query_as(
                "SELECT b.id, b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        (SELECT GROUP_CONCAT(a.name, ', ')
                           FROM book_authors ba JOIN authors a ON a.id = ba.author_id
                          WHERE ba.book_id = b.id) AS authors,
                        (SELECT bf2.rel_path_raw FROM book_files bf2
                           JOIN collection_access ca2 ON ca2.collection_id = bf2.collection_id
                          WHERE bf2.book_id = b.id AND bf2.collection_id = ?
                            AND bf2.status = 'present'
                            AND ca2.user_id = ? AND ca2.level IN ('read', 'write')
                          ORDER BY bf2.id LIMIT 1) AS first_file_rel_path_raw
                 FROM books b
                 LEFT JOIN series s ON s.id = b.series_id
                 LEFT JOIN publishers p ON p.id = b.publisher_id
                 WHERE b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                         JOIN collection_access ca ON ca.collection_id = bf.collection_id
                        WHERE bf.book_id = b.id AND bf.collection_id = ?
                          AND bf.status = 'present'
                          AND ca.user_id = ? AND ca.level IN ('read', 'write'))
                 ORDER BY b.title_sort, b.id LIMIT ? OFFSET ?",
            )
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

    // ---- search / missing / duplicates (all filtered in SQL) ----

    /// Full-text search over visible books (FTS5, plan section 7): only
    /// books with >=1 accessible `present` file (hidden excluded) match.
    /// `total` and every facet are computed over the whole post-filter
    /// match set, before pagination, so counts never leak inaccessible
    /// books. Facets are capped at 100 values per facet type.
    pub async fn search_visible_books(
        &self,
        user_id: i64,
        is_admin: bool,
        query: &str,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<SearchRow>, i64, SearchFacets), StorageError> {
        let Some(fts) = fts_escape(query) else {
            return Ok((Vec::new(), 0, SearchFacets::default()));
        };
        if is_admin {
            let total: i64 = sqlx::query_scalar(
                "WITH matched AS (
                     SELECT b.id AS book_id
                     FROM books_fts
                     JOIN books b ON b.id = books_fts.rowid
                     WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                           SELECT 1 FROM book_files bf
                            WHERE bf.book_id = b.id AND bf.status = 'present'))
                 SELECT COUNT(*) FROM matched",
            )
            .bind(&fts)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let rows: Vec<SearchRow> = sqlx::query_as(
                "WITH matched AS (
                     SELECT b.id AS book_id, bm25(books_fts) AS rank,
                            snippet(books_fts, 4, '', '', ' … ', 24) AS snippet
                     FROM books_fts
                     JOIN books b ON b.id = books_fts.rowid
                     WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                           SELECT 1 FROM book_files bf
                            WHERE bf.book_id = b.id AND bf.status = 'present'))
                 SELECT b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        (SELECT GROUP_CONCAT(a.name, ', ')
                           FROM book_authors ba JOIN authors a ON a.id = ba.author_id
                          WHERE ba.book_id = b.id) AS authors,
                        (SELECT bf2.rel_path_raw FROM book_files bf2
                          WHERE bf2.book_id = b.id AND bf2.status = 'present'
                          ORDER BY bf2.id LIMIT 1) AS first_file_rel_path_raw,
                        m.rank, m.snippet
                 FROM matched m
                 JOIN books b ON b.id = m.book_id
                 LEFT JOIN series s ON s.id = b.series_id
                 LEFT JOIN publishers p ON p.id = b.publisher_id
                 ORDER BY m.rank, b.title_sort, b.id LIMIT ? OFFSET ?",
            )
            .bind(&fts)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
            let facets = self.search_facets_admin(&fts).await?;
            Ok((rows, total, facets))
        } else {
            let total: i64 = sqlx::query_scalar(
                "WITH matched AS (
                     SELECT b.id AS book_id
                     FROM books_fts
                     JOIN books b ON b.id = books_fts.rowid
                     WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                           SELECT 1 FROM book_files bf
                             JOIN collection_access ca ON ca.collection_id = bf.collection_id
                            WHERE bf.book_id = b.id AND bf.status = 'present'
                              AND ca.user_id = ? AND ca.level IN ('read', 'write')))
                 SELECT COUNT(*) FROM matched",
            )
            .bind(&fts)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let rows: Vec<SearchRow> = sqlx::query_as(
                "WITH matched AS (
                     SELECT b.id AS book_id, bm25(books_fts) AS rank,
                            snippet(books_fts, 4, '', '', ' … ', 24) AS snippet
                     FROM books_fts
                     JOIN books b ON b.id = books_fts.rowid
                     WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                           SELECT 1 FROM book_files bf
                             JOIN collection_access ca ON ca.collection_id = bf.collection_id
                            WHERE bf.book_id = b.id AND bf.status = 'present'
                              AND ca.user_id = ? AND ca.level IN ('read', 'write')))
                 SELECT b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        (SELECT GROUP_CONCAT(a.name, ', ')
                           FROM book_authors ba JOIN authors a ON a.id = ba.author_id
                          WHERE ba.book_id = b.id) AS authors,
                        (SELECT bf2.rel_path_raw FROM book_files bf2
                           JOIN collection_access ca2 ON ca2.collection_id = bf2.collection_id
                          WHERE bf2.book_id = b.id AND bf2.status = 'present'
                            AND ca2.user_id = ? AND ca2.level IN ('read', 'write')
                          ORDER BY bf2.id LIMIT 1) AS first_file_rel_path_raw,
                        m.rank, m.snippet
                 FROM matched m
                 JOIN books b ON b.id = m.book_id
                 LEFT JOIN series s ON s.id = b.series_id
                 LEFT JOIN publishers p ON p.id = b.publisher_id
                 ORDER BY m.rank, b.title_sort, b.id LIMIT ? OFFSET ?",
            )
            .bind(&fts)
            .bind(user_id)
            .bind(user_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
            let facets = self.search_facets_user(user_id, &fts).await?;
            Ok((rows, total, facets))
        }
    }

    async fn search_facets_admin(&self, fts: &str) -> Result<SearchFacets, StorageError> {
        let authors: Vec<FacetCount> = sqlx::query_as(
            "WITH matched AS (
                 SELECT b.id AS book_id FROM books_fts JOIN books b ON b.id = books_fts.rowid
                 WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf WHERE bf.book_id = b.id AND bf.status = 'present'))
             SELECT a.name AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m
             JOIN book_authors ba ON ba.book_id = m.book_id
             JOIN authors a ON a.id = ba.author_id
             GROUP BY a.name ORDER BY count DESC, a.name LIMIT 100",
        )
        .bind(fts)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let series: Vec<FacetCount> = sqlx::query_as(
            "WITH matched AS (
                 SELECT b.id AS book_id FROM books_fts JOIN books b ON b.id = books_fts.rowid
                 WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf WHERE bf.book_id = b.id AND bf.status = 'present'))
             SELECT s.name AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m JOIN books b ON b.id = m.book_id
             JOIN series s ON s.id = b.series_id
             GROUP BY s.name ORDER BY count DESC, s.name LIMIT 100",
        )
        .bind(fts)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let languages: Vec<FacetCount> = sqlx::query_as(
            "WITH matched AS (
                 SELECT b.id AS book_id FROM books_fts JOIN books b ON b.id = books_fts.rowid
                 WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf WHERE bf.book_id = b.id AND bf.status = 'present'))
             SELECT b.language AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m JOIN books b ON b.id = m.book_id
             WHERE b.language IS NOT NULL AND b.language <> ''
             GROUP BY b.language ORDER BY count DESC, b.language LIMIT 100",
        )
        .bind(fts)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let formats: Vec<FacetCount> = sqlx::query_as(
            "WITH matched AS (
                 SELECT b.id AS book_id FROM books_fts JOIN books b ON b.id = books_fts.rowid
                 WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf WHERE bf.book_id = b.id AND bf.status = 'present'))
             SELECT bf.format AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m
             JOIN book_files bf ON bf.book_id = m.book_id AND bf.status = 'present'
             GROUP BY bf.format ORDER BY count DESC, bf.format LIMIT 100",
        )
        .bind(fts)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(SearchFacets {
            authors,
            series,
            languages,
            formats,
        })
    }

    async fn search_facets_user(
        &self,
        user_id: i64,
        fts: &str,
    ) -> Result<SearchFacets, StorageError> {
        let authors: Vec<FacetCount> = sqlx::query_as(
            "WITH matched AS (
                 SELECT b.id AS book_id FROM books_fts JOIN books b ON b.id = books_fts.rowid
                 WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                         JOIN collection_access ca ON ca.collection_id = bf.collection_id
                        WHERE bf.book_id = b.id AND bf.status = 'present'
                          AND ca.user_id = ? AND ca.level IN ('read', 'write')))
             SELECT a.name AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m
             JOIN book_authors ba ON ba.book_id = m.book_id
             JOIN authors a ON a.id = ba.author_id
             GROUP BY a.name ORDER BY count DESC, a.name LIMIT 100",
        )
        .bind(fts)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let series: Vec<FacetCount> = sqlx::query_as(
            "WITH matched AS (
                 SELECT b.id AS book_id FROM books_fts JOIN books b ON b.id = books_fts.rowid
                 WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                         JOIN collection_access ca ON ca.collection_id = bf.collection_id
                        WHERE bf.book_id = b.id AND bf.status = 'present'
                          AND ca.user_id = ? AND ca.level IN ('read', 'write')))
             SELECT s.name AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m JOIN books b ON b.id = m.book_id
             JOIN series s ON s.id = b.series_id
             GROUP BY s.name ORDER BY count DESC, s.name LIMIT 100",
        )
        .bind(fts)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let languages: Vec<FacetCount> = sqlx::query_as(
            "WITH matched AS (
                 SELECT b.id AS book_id FROM books_fts JOIN books b ON b.id = books_fts.rowid
                 WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                         JOIN collection_access ca ON ca.collection_id = bf.collection_id
                        WHERE bf.book_id = b.id AND bf.status = 'present'
                          AND ca.user_id = ? AND ca.level IN ('read', 'write')))
             SELECT b.language AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m JOIN books b ON b.id = m.book_id
             WHERE b.language IS NOT NULL AND b.language <> ''
             GROUP BY b.language ORDER BY count DESC, b.language LIMIT 100",
        )
        .bind(fts)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let formats: Vec<FacetCount> = sqlx::query_as(
            "WITH matched AS (
                 SELECT b.id AS book_id FROM books_fts JOIN books b ON b.id = books_fts.rowid
                 WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                         JOIN collection_access ca ON ca.collection_id = bf.collection_id
                        WHERE bf.book_id = b.id AND bf.status = 'present'
                          AND ca.user_id = ? AND ca.level IN ('read', 'write')))
             SELECT bf.format AS name, COUNT(DISTINCT m.book_id) AS count
             FROM matched m
             JOIN book_files bf ON bf.book_id = m.book_id AND bf.status = 'present'
             JOIN collection_access ca ON ca.collection_id = bf.collection_id
              AND ca.user_id = ? AND ca.level IN ('read', 'write')
             GROUP BY bf.format ORDER BY count DESC, bf.format LIMIT 100",
        )
        .bind(fts)
        .bind(user_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(SearchFacets {
            authors,
            series,
            languages,
            formats,
        })
    }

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

    /// True when the actor may edit this book: write on >=1 collection
    /// holding a `present` file of the (non-hidden) book. Admins: any
    /// present file. Callers check visibility first and answer
    /// invisible/nonexistent/hidden uniformly as 404.
    pub async fn book_is_writable(
        &self,
        user_id: i64,
        is_admin: bool,
        book_uuid: &str,
    ) -> Result<bool, StorageError> {
        if is_admin {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM books b
                 JOIN book_files bf ON bf.book_id = b.id
                 WHERE b.uuid = ? AND b.hidden = 0 AND bf.status = 'present'",
            )
            .bind(book_uuid)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            Ok(n > 0)
        } else {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM books b
                 JOIN book_files bf ON bf.book_id = b.id
                 JOIN collection_access ca ON ca.collection_id = bf.collection_id
                 WHERE b.uuid = ? AND b.hidden = 0 AND bf.status = 'present'
                   AND ca.user_id = ? AND ca.level = 'write'",
            )
            .bind(book_uuid)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            Ok(n > 0)
        }
    }

    /// All files (any status) of one book, ordered by file id. Used by
    /// merge/split to compute the affected-collection write set and the
    /// file partition (present vs missing) — the visible-book queries
    /// only ever return `present` files, so this is deliberately broader.
    pub async fn list_book_files(&self, book_id: i64) -> Result<Vec<BookFileRow>, StorageError> {
        sqlx::query_as::<_, BookFileRow>("SELECT * FROM book_files WHERE book_id = ? ORDER BY id")
            .bind(book_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
    }

    /// True when the actor holds `write` on *every* collection in
    /// `collection_ids` (merge/split gate, plan section 7). Admins: true.
    /// An empty set is never writable (fail closed): a book with no
    /// files is invisible, so callers must not reach this with an empty
    /// set, and an empty set must not silently pass.
    pub async fn all_collections_writable(
        &self,
        user_id: i64,
        is_admin: bool,
        collection_ids: &[i64],
    ) -> Result<bool, StorageError> {
        if is_admin {
            return Ok(true);
        }
        if collection_ids.is_empty() {
            return Ok(false);
        }
        let mut ids: Vec<i64> = collection_ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM collection_access
              WHERE user_id = ? AND level = 'write' AND collection_id IN (SELECT value FROM json_each(?))",
        )
        .bind(user_id)
        .bind(serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_string()))
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(n as usize == ids.len())
    }

    /// All `user_book_state` rows for the given books (merge input:
    /// most-recent-wins per user is computed by the server from
    /// `updated_at`).
    pub async fn list_user_book_states(
        &self,
        book_ids: &[i64],
    ) -> Result<Vec<UserBookStateRow>, StorageError> {
        if book_ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids_json = serde_json::to_string(book_ids).unwrap_or_else(|_| "[]".to_string());
        sqlx::query_as::<_, UserBookStateRow>(
            "SELECT user_id, book_id, status, rating, progress_json, updated_at
               FROM user_book_state WHERE book_id IN (SELECT value FROM json_each(?))
               ORDER BY user_id, updated_at",
        )
        .bind(ids_json)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }

    /// All `shelf_books` rows naming the given books (merge input:
    /// shelf union is applied by the transaction).
    pub async fn list_shelf_books_for_books(
        &self,
        book_ids: &[i64],
    ) -> Result<Vec<ShelfBookRow>, StorageError> {
        if book_ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids_json = serde_json::to_string(book_ids).unwrap_or_else(|_| "[]".to_string());
        sqlx::query_as::<_, ShelfBookRow>(
            "SELECT shelf_id, book_id, position FROM shelf_books
              WHERE book_id IN (SELECT value FROM json_each(?))
              ORDER BY shelf_id, position",
        )
        .bind(ids_json)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }

    /// All assets of one book (split input: assets whose source file
    /// moves are transferred to the new book).
    pub async fn list_book_assets(&self, book_id: i64) -> Result<Vec<BookAssetRow>, StorageError> {
        sqlx::query_as::<_, BookAssetRow>(
            "SELECT book_id, kind, variant, path, source_file_id
               FROM book_assets WHERE book_id = ? ORDER BY kind, variant",
        )
        .bind(book_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }

    /// Full scalar metadata patch (HTTP edit path): writes every scalar
    /// book column, resolving series/publisher names to ids (empty name
    /// clears). Callers (server) check visibility, write access, and
    /// locked fields before calling; this method itself is unguarded.
    #[allow(clippy::too_many_arguments)]
    pub async fn patch_book_metadata(
        &self,
        id: i64,
        title: &str,
        title_sort: &str,
        series: Option<&str>,
        series_index: Option<f64>,
        publisher: Option<&str>,
        pubdate: Option<&str>,
        language: Option<&str>,
        description: Option<&str>,
        source_rating: Option<i64>,
    ) -> Result<(), StorageError> {
        let series_id = match series {
            Some(s) if !s.is_empty() => Some(self.ensure_series(s).await?),
            _ => None,
        };
        let publisher_id = match publisher {
            Some(p) if !p.is_empty() => Some(self.ensure_publisher(p).await?),
            _ => None,
        };
        sqlx::query(
            "UPDATE books SET title = ?, title_sort = ?, series_id = ?,
                              series_index = ?, publisher_id = ?, pubdate = ?,
                              language = ?, description = ?, source_rating = ?,
                              updated_at = datetime('now')
             WHERE id = ?",
        )
        .bind(title)
        .bind(title_sort)
        .bind(series_id)
        .bind(series_index)
        .bind(publisher_id)
        .bind(pubdate)
        .bind(language)
        .bind(description)
        .bind(source_rating)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    // ---- shelves (per-user; own rows only, re-checked on every read) ----
    //
    // Shelf sharing gap (documented, stricter option): the schema carries
    // a `shared` flag but no shelf-shares table, so there is no explicit
    // share list to check. Access is therefore own-only for everyone
    // (admins included): `user_id` equality is enforced in every query
    // below, and another user's shelf uuid is indistinguishable from a
    // nonexistent one. The flag is stored but grants nothing.

    pub async fn create_shelf(
        &self,
        user_id: i64,
        name: &str,
        shared: bool,
    ) -> Result<ShelfRow, StorageError> {
        let uuid = new_uuid();
        let id =
            sqlx::query("INSERT INTO shelves (uuid, user_id, name, shared) VALUES (?, ?, ?, ?)")
                .bind(&uuid)
                .bind(user_id)
                .bind(name)
                .bind(shared)
                .execute(&self.pool)
                .await
                .map_err(db_err)?
                .last_insert_rowid();
        sqlx::query_as::<_, ShelfRow>("SELECT * FROM shelves WHERE id = ?")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)
    }

    /// Own shelves only, with the count of *visible* books on each
    /// (post-filter, so a shelf count cannot leak book existence after
    /// access is revoked). `is_admin` only widens the book-visibility
    /// test, never shelf ownership.
    pub async fn list_shelves(
        &self,
        user_id: i64,
        is_admin: bool,
    ) -> Result<Vec<ShelfWithCount>, StorageError> {
        if is_admin {
            sqlx::query_as::<_, ShelfWithCount>(
                "SELECT s.id, s.uuid, s.user_id, s.name, s.shared,
                        (SELECT COUNT(*) FROM shelf_books sb
                          JOIN books b ON b.id = sb.book_id
                         WHERE sb.shelf_id = s.id AND b.hidden = 0 AND EXISTS (
                               SELECT 1 FROM book_files bf
                                WHERE bf.book_id = b.id AND bf.status = 'present')) AS book_count
                 FROM shelves s WHERE s.user_id = ? ORDER BY s.name, s.id",
            )
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
        } else {
            sqlx::query_as::<_, ShelfWithCount>(
                "SELECT s.id, s.uuid, s.user_id, s.name, s.shared,
                        (SELECT COUNT(*) FROM shelf_books sb
                          JOIN books b ON b.id = sb.book_id
                         WHERE sb.shelf_id = s.id AND b.hidden = 0 AND EXISTS (
                               SELECT 1 FROM book_files bf
                                 JOIN collection_access ca ON ca.collection_id = bf.collection_id
                                WHERE bf.book_id = b.id AND bf.status = 'present'
                                  AND ca.user_id = ? AND ca.level IN ('read', 'write'))) AS book_count
                 FROM shelves s WHERE s.user_id = ? ORDER BY s.name, s.id",
            )
            .bind(user_id)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
        }
    }

    pub async fn get_shelf(
        &self,
        user_id: i64,
        is_admin: bool,
        shelf_uuid: &str,
    ) -> Result<Option<ShelfWithCount>, StorageError> {
        let list = self.list_shelves(user_id, is_admin).await?;
        Ok(list.into_iter().find(|s| s.uuid == shelf_uuid))
    }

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
        let rows = if is_admin {
            sqlx::query_as(
                "SELECT b.id, b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        (SELECT GROUP_CONCAT(a.name, ', ')
                           FROM book_authors ba JOIN authors a ON a.id = ba.author_id
                          WHERE ba.book_id = b.id) AS authors,
                        (SELECT bf2.rel_path_raw FROM book_files bf2
                          WHERE bf2.book_id = b.id AND bf2.status = 'present'
                          ORDER BY bf2.id LIMIT 1) AS first_file_rel_path_raw
                 FROM shelf_books sb
                 JOIN books b ON b.id = sb.book_id
                 LEFT JOIN series s ON s.id = b.series_id
                 LEFT JOIN publishers p ON p.id = b.publisher_id
                 WHERE sb.shelf_id = ? AND b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                        WHERE bf.book_id = b.id AND bf.status = 'present')
                 ORDER BY sb.position, b.title_sort, b.id",
            )
            .bind(shelf_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?
        } else {
            sqlx::query_as(
                "SELECT b.id, b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        (SELECT GROUP_CONCAT(a.name, ', ')
                           FROM book_authors ba JOIN authors a ON a.id = ba.author_id
                          WHERE ba.book_id = b.id) AS authors,
                        (SELECT bf2.rel_path_raw FROM book_files bf2
                           JOIN collection_access ca2 ON ca2.collection_id = bf2.collection_id
                          WHERE bf2.book_id = b.id AND bf2.status = 'present'
                            AND ca2.user_id = ? AND ca2.level IN ('read', 'write')
                          ORDER BY bf2.id LIMIT 1) AS first_file_rel_path_raw
                 FROM shelf_books sb
                 JOIN books b ON b.id = sb.book_id
                 LEFT JOIN series s ON s.id = b.series_id
                 LEFT JOIN publishers p ON p.id = b.publisher_id
                 WHERE sb.shelf_id = ? AND b.hidden = 0 AND EXISTS (
                       SELECT 1 FROM book_files bf
                         JOIN collection_access ca ON ca.collection_id = bf.collection_id
                        WHERE bf.book_id = b.id AND bf.status = 'present'
                          AND ca.user_id = ? AND ca.level IN ('read', 'write'))
                 ORDER BY sb.position, b.title_sort, b.id",
            )
            .bind(user_id)
            .bind(shelf_id)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?
        };
        Ok(Some(rows))
    }

    /// Add a visible book to an owned shelf (idempotent). The two
    /// failure outcomes are returned distinctly here but callers must
    /// answer both with the identical 404 (no existence oracle).
    pub async fn add_book_to_shelf(
        &self,
        user_id: i64,
        is_admin: bool,
        shelf_uuid: &str,
        book_uuid: &str,
    ) -> Result<ShelfBookAdd, StorageError> {
        let shelf_id: Option<i64> =
            sqlx::query_scalar("SELECT id FROM shelves WHERE uuid = ? AND user_id = ?")
                .bind(shelf_uuid)
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(db_err)?;
        let Some(shelf_id) = shelf_id else {
            return Ok(ShelfBookAdd::ShelfNotFound);
        };
        let Some(book) = self
            .visible_book_detail(user_id, is_admin, book_uuid)
            .await?
        else {
            return Ok(ShelfBookAdd::BookNotVisible);
        };
        sqlx::query(
            "INSERT OR IGNORE INTO shelf_books (shelf_id, book_id, position)
             SELECT ?, ?, COALESCE((SELECT MAX(position) FROM shelf_books WHERE shelf_id = ?), -1) + 1",
        )
        .bind(shelf_id)
        .bind(book.id)
        .bind(shelf_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(ShelfBookAdd::Added)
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
    /// succeeds, so the response cannot probe invisible books.
    pub async fn remove_book_from_shelf(
        &self,
        user_id: i64,
        shelf_uuid: &str,
        book_uuid: &str,
    ) -> Result<bool, StorageError> {
        let shelf_id: Option<i64> =
            sqlx::query_scalar("SELECT id FROM shelves WHERE uuid = ? AND user_id = ?")
                .bind(shelf_uuid)
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(db_err)?;
        let Some(shelf_id) = shelf_id else {
            return Ok(false);
        };
        sqlx::query(
            "DELETE FROM shelf_books
             WHERE shelf_id = ? AND book_id = (SELECT id FROM books WHERE uuid = ?)",
        )
        .bind(shelf_id)
        .bind(book_uuid)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(true)
    }

    /// Delete an owned shelf (shelf_books cascade). False when the shelf
    /// is not the caller's or does not exist.
    pub async fn delete_shelf(&self, user_id: i64, shelf_uuid: &str) -> Result<bool, StorageError> {
        let r = sqlx::query("DELETE FROM shelves WHERE uuid = ? AND user_id = ?")
            .bind(shelf_uuid)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(r.rows_affected() > 0)
    }

    // ---- users ----

    pub async fn create_user(
        &self,
        username: &str,
        display_name: Option<&str>,
        password_hash: &str,
        role: &str,
    ) -> Result<UserRow, StorageError> {
        if role != "admin" && role != "user" {
            return Err(StorageError::InvalidInput(format!("bad role {role}")));
        }
        let uuid = new_uuid();
        sqlx::query(
            "INSERT INTO users (uuid, username, display_name, password_hash, role)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&uuid)
        .bind(username)
        .bind(display_name)
        .bind(password_hash)
        .bind(role)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        self.get_user_by_name(username).await
    }

    pub async fn get_user_by_name(&self, username: &str) -> Result<UserRow, StorageError> {
        sqlx::query_as::<_, UserRow>("SELECT * FROM users WHERE username = ?")
            .bind(username)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("user {username}")))
    }

    pub async fn get_user(&self, id: i64) -> Result<UserRow, StorageError> {
        sqlx::query_as::<_, UserRow>("SELECT * FROM users WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("user id {id}")))
    }

    pub async fn set_password_hash(&self, id: i64, hash: &str) -> Result<(), StorageError> {
        sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
            .bind(hash)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        self.delete_user_sessions(id).await
    }

    pub async fn disable_user(&self, id: i64, disabled: bool) -> Result<(), StorageError> {
        sqlx::query("UPDATE users SET disabled = ? WHERE id = ?")
            .bind(disabled)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        if disabled {
            self.delete_user_sessions(id).await?;
        }
        Ok(())
    }

    pub async fn list_users(&self) -> Result<Vec<UserRow>, StorageError> {
        sqlx::query_as::<_, UserRow>("SELECT * FROM users ORDER BY username")
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
    }

    // ---- sessions (opaque, server-side; secrets stored hashed) ----

    pub async fn create_session(
        &self,
        id_hash: &str,
        prefix: &str,
        user_id: i64,
        expires_at: &str,
        absolute_expires_at: &str,
        user_agent: Option<&str>,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "INSERT INTO sessions (id, prefix, user_id, expires_at, absolute_expires_at, user_agent)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(id_hash)
        .bind(prefix)
        .bind(user_id)
        .bind(expires_at)
        .bind(absolute_expires_at)
        .bind(user_agent)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn get_session(&self, id_hash: &str) -> Result<Option<SessionRow>, StorageError> {
        sqlx::query_as::<_, SessionRow>(
            "SELECT * FROM sessions
             WHERE id = ? AND expires_at > datetime('now')
               AND absolute_expires_at IS NOT NULL
               AND absolute_expires_at > datetime('now')",
        )
        .bind(id_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)
    }

    pub async fn touch_session(&self, id_hash: &str, expires_at: &str) -> Result<(), StorageError> {
        sqlx::query("UPDATE sessions SET expires_at = ? WHERE id = ?")
            .bind(expires_at)
            .bind(id_hash)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn delete_session(&self, id_hash: &str) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(id_hash)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn delete_user_sessions(&self, user_id: i64) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM sessions WHERE user_id = ?")
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn list_user_sessions(&self, user_id: i64) -> Result<Vec<SessionRow>, StorageError> {
        sqlx::query_as::<_, SessionRow>(
            "SELECT * FROM sessions WHERE user_id = ? ORDER BY expires_at DESC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }

    // ---- API tokens (secret shown once; only prefix + hash stored) ----

    pub async fn create_token(
        &self,
        user_id: i64,
        name: &str,
        prefix: &str,
        token_hash: &str,
        scopes: &str,
        expires_at: Option<&str>,
    ) -> Result<TokenRow, StorageError> {
        sqlx::query(
            "INSERT INTO api_tokens (user_id, name, prefix, token_hash, scopes, expires_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(user_id)
        .bind(name)
        .bind(prefix)
        .bind(token_hash)
        .bind(scopes)
        .bind(expires_at)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        // Read back without the expiry filter `get_token_by_prefix`
        // applies: inserting an already-expired token must still
        // return its row (authentication filters expiry separately).
        sqlx::query_as::<_, TokenRow>("SELECT * FROM api_tokens WHERE prefix = ?")
            .bind(prefix)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::Corrupt("token vanished after insert".to_string()))
    }

    pub async fn get_token_by_prefix(
        &self,
        prefix: &str,
    ) -> Result<Option<TokenRow>, StorageError> {
        sqlx::query_as::<_, TokenRow>(
            "SELECT * FROM api_tokens WHERE prefix = ? AND (expires_at IS NULL OR expires_at > datetime('now'))",
        )
        .bind(prefix)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)
    }

    pub async fn touch_token(&self, id: i64) -> Result<(), StorageError> {
        sqlx::query("UPDATE api_tokens SET last_used_at = datetime('now') WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn revoke_token(&self, id: i64) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM api_tokens WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn list_user_tokens(&self, user_id: i64) -> Result<Vec<TokenRow>, StorageError> {
        sqlx::query_as::<_, TokenRow>("SELECT * FROM api_tokens WHERE user_id = ? ORDER BY id")
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
    }

    // ---- collection sharing ----

    pub async fn grant_access(
        &self,
        collection_id: i64,
        user_id: i64,
        level: &str,
        granted_by: Option<&str>,
    ) -> Result<(), StorageError> {
        if level != "read" && level != "write" {
            return Err(StorageError::InvalidInput(format!("bad level {level}")));
        }
        sqlx::query(
            "INSERT INTO collection_access (collection_id, user_id, level, granted_by)
             VALUES (?, ?, ?, ?)
             ON CONFLICT (collection_id, user_id)
             DO UPDATE SET level = excluded.level, granted_by = excluded.granted_by, granted_at = datetime('now')",
        )
        .bind(collection_id)
        .bind(user_id)
        .bind(level)
        .bind(granted_by)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn revoke_access(
        &self,
        collection_id: i64,
        user_id: i64,
    ) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM collection_access WHERE collection_id = ? AND user_id = ?")
            .bind(collection_id)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn list_members(&self, collection_id: i64) -> Result<Vec<MemberRow>, StorageError> {
        sqlx::query_as::<_, MemberRow>(
            "SELECT ca.user_id, u.username, ca.level, ca.granted_at
             FROM collection_access ca JOIN users u ON u.id = ca.user_id
             WHERE ca.collection_id = ?
             ORDER BY u.username",
        )
        .bind(collection_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }

    pub async fn get_access(
        &self,
        collection_id: i64,
        user_id: i64,
    ) -> Result<Option<String>, StorageError> {
        sqlx::query_scalar::<_, String>(
            "SELECT level FROM collection_access WHERE collection_id = ? AND user_id = ?",
        )
        .bind(collection_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)
    }

    // ---- controlled vocabularies ----

    async fn ensure_named(
        &self,
        insert_sql: &'static str,
        select_sql: &'static str,
        name: &str,
        sort: &str,
    ) -> Result<i64, StorageError> {
        // Callers pass literal SQL only (sqlx 0.9 enforces static SQL).
        sqlx::query(insert_sql)
            .bind(name)
            .bind(sort)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        sqlx::query_scalar::<_, i64>(select_sql)
            .bind(name)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)
    }

    pub async fn ensure_author(&self, name: &str) -> Result<i64, StorageError> {
        self.ensure_named(
            "INSERT OR IGNORE INTO authors (name, sort) VALUES (?, ?)",
            "SELECT id FROM authors WHERE name = ?",
            name,
            name,
        )
        .await
    }

    pub async fn ensure_series(&self, name: &str) -> Result<i64, StorageError> {
        self.ensure_named(
            "INSERT OR IGNORE INTO series (name, sort) VALUES (?, ?)",
            "SELECT id FROM series WHERE name = ?",
            name,
            name,
        )
        .await
    }

    pub async fn ensure_tag(&self, name: &str) -> Result<i64, StorageError> {
        let insert = "INSERT OR IGNORE INTO tags (name) VALUES (?)";
        sqlx::query(insert)
            .bind(name)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        sqlx::query_scalar::<_, i64>("SELECT id FROM tags WHERE name = ?")
            .bind(name)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)
    }

    pub async fn ensure_publisher(&self, name: &str) -> Result<i64, StorageError> {
        let insert = "INSERT OR IGNORE INTO publishers (name) VALUES (?)";
        sqlx::query(insert)
            .bind(name)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        sqlx::query_scalar::<_, i64>("SELECT id FROM publishers WHERE name = ?")
            .bind(name)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)
    }

    // ---- books ----

    #[allow(clippy::too_many_arguments)]
    pub async fn insert_book(
        &self,
        title: &str,
        title_sort: &str,
        series: Option<&str>,
        series_index: Option<f64>,
        publisher: Option<&str>,
        language: Option<&str>,
        description: Option<&str>,
    ) -> Result<BookRow, StorageError> {
        let series_id = match series {
            Some(s) if !s.is_empty() => Some(self.ensure_series(s).await?),
            _ => None,
        };
        let publisher_id = match publisher {
            Some(p) if !p.is_empty() => Some(self.ensure_publisher(p).await?),
            _ => None,
        };
        let uuid = new_uuid();
        let id = sqlx::query(
            "INSERT INTO books (uuid, title, title_sort, series_id, series_index,
                                publisher_id, language, description)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&uuid)
        .bind(title)
        .bind(title_sort)
        .bind(series_id)
        .bind(series_index)
        .bind(publisher_id)
        .bind(language)
        .bind(description)
        .execute(&self.pool)
        .await
        .map_err(db_err)?
        .last_insert_rowid();
        self.get_book(id).await
    }

    pub async fn get_book(&self, id: i64) -> Result<BookRow, StorageError> {
        sqlx::query_as::<_, BookRow>("SELECT * FROM books WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("book id {id}")))
    }

    pub async fn get_book_by_uuid(&self, uuid: &str) -> Result<BookRow, StorageError> {
        sqlx::query_as::<_, BookRow>("SELECT * FROM books WHERE uuid = ?")
            .bind(uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("book uuid {uuid}")))
    }

    /// Rescan metadata refresh: files are the source of truth in Phase 1
    /// (no user edits exist yet to protect).
    #[allow(clippy::too_many_arguments)]
    pub async fn update_book_metadata(
        &self,
        id: i64,
        title: &str,
        title_sort: &str,
        series: Option<&str>,
        series_index: Option<f64>,
        publisher: Option<&str>,
        language: Option<&str>,
        description: Option<&str>,
    ) -> Result<(), StorageError> {
        let series_id = match series {
            Some(s) if !s.is_empty() => Some(self.ensure_series(s).await?),
            _ => None,
        };
        let publisher_id = match publisher {
            Some(p) if !p.is_empty() => Some(self.ensure_publisher(p).await?),
            _ => None,
        };
        sqlx::query(
            "UPDATE books SET title = ?, title_sort = ?, series_id = ?,
                              series_index = ?, publisher_id = ?, language = ?,
                              description = ?, updated_at = datetime('now')
             WHERE id = ?",
        )
        .bind(title)
        .bind(title_sort)
        .bind(series_id)
        .bind(series_index)
        .bind(publisher_id)
        .bind(language)
        .bind(description)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    /// Soft-hide / unhide a book (lifecycle delete is a hide; hidden
    /// books are excluded from every visible-book query).
    pub async fn set_book_hidden(&self, book_id: i64, hidden: bool) -> Result<(), StorageError> {
        sqlx::query("UPDATE books SET hidden = ?, updated_at = datetime('now') WHERE id = ?")
            .bind(hidden)
            .bind(book_id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn link_author(
        &self,
        book_id: i64,
        author_id: i64,
        position: i64,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "INSERT OR IGNORE INTO book_authors (book_id, author_id, position) VALUES (?, ?, ?)",
        )
        .bind(book_id)
        .bind(author_id)
        .bind(position)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn link_tag(&self, book_id: i64, tag_id: i64) -> Result<(), StorageError> {
        sqlx::query("INSERT OR IGNORE INTO book_tags (book_id, tag_id) VALUES (?, ?)")
            .bind(book_id)
            .bind(tag_id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// Author names for one book, in position order (detail DTO source;
    /// the list views use the `GROUP_CONCAT` string). Empty when the
    /// book has no authors.
    pub async fn book_author_names(&self, book_id: i64) -> Result<Vec<String>, StorageError> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT a.name FROM book_authors ba
              JOIN authors a ON a.id = ba.author_id
              WHERE ba.book_id = ? ORDER BY ba.position, a.name",
        )
        .bind(book_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(|(n,)| n).collect())
    }

    /// Tag names for one book, ordered by name (tags carry no position).
    pub async fn book_tag_names(&self, book_id: i64) -> Result<Vec<String>, StorageError> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT t.name FROM book_tags bt
              JOIN tags t ON t.id = bt.tag_id
              WHERE bt.book_id = ? ORDER BY t.name",
        )
        .bind(book_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(|(n,)| n).collect())
    }

    /// Identifiers for one book as (scheme, value) pairs, ordered by
    /// scheme then value (deterministic for detail DTOs).
    pub async fn book_identifiers(
        &self,
        book_id: i64,
    ) -> Result<Vec<(String, String)>, StorageError> {
        sqlx::query_as::<_, (String, String)>(
            "SELECT scheme, value FROM identifiers WHERE book_id = ? ORDER BY scheme, value",
        )
        .bind(book_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }

    pub async fn insert_identifier(
        &self,
        book_id: i64,
        scheme: &str,
        value: &str,
    ) -> Result<(), StorageError> {
        sqlx::query("INSERT OR IGNORE INTO identifiers (book_id, scheme, value) VALUES (?, ?, ?)")
            .bind(book_id)
            .bind(scheme)
            .bind(value)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn upsert_asset(
        &self,
        book_id: i64,
        kind: &str,
        variant: &str,
        path: &str,
        source_file_id: Option<i64>,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "INSERT INTO book_assets (book_id, kind, variant, path, source_file_id)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (book_id, kind, variant)
             DO UPDATE SET path = excluded.path, source_file_id = excluded.source_file_id",
        )
        .bind(book_id)
        .bind(kind)
        .bind(variant)
        .bind(path)
        .bind(source_file_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    // ---- book files ----

    #[allow(clippy::too_many_arguments)]
    pub async fn insert_file(
        &self,
        book_id: i64,
        collection_id: i64,
        raw: &str,
        norm: &str,
        format: &str,
        size: i64,
        mtime_ns: i64,
        fingerprint: &str,
        content_hash: Option<&str>,
    ) -> Result<BookFileRow, StorageError> {
        let uuid = new_uuid();
        let id = sqlx::query(
            "INSERT INTO book_files (uuid, book_id, collection_id, rel_path_raw,
                                     rel_path_norm, format, size, mtime_ns,
                                     fingerprint, content_hash)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&uuid)
        .bind(book_id)
        .bind(collection_id)
        .bind(raw)
        .bind(norm)
        .bind(format)
        .bind(size)
        .bind(mtime_ns)
        .bind(fingerprint)
        .bind(content_hash)
        .execute(&self.pool)
        .await
        .map_err(db_err)?
        .last_insert_rowid();
        self.get_file(id).await
    }

    pub async fn get_file(&self, id: i64) -> Result<BookFileRow, StorageError> {
        sqlx::query_as::<_, BookFileRow>("SELECT * FROM book_files WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("file id {id}")))
    }

    pub async fn list_files_by_collection(
        &self,
        collection_id: i64,
    ) -> Result<Vec<BookFileRow>, StorageError> {
        sqlx::query_as::<_, BookFileRow>(
            "SELECT * FROM book_files WHERE collection_id = ? ORDER BY rel_path_raw",
        )
        .bind(collection_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }

    pub async fn touch_file(&self, id: i64) -> Result<(), StorageError> {
        sqlx::query("UPDATE book_files SET last_seen_at = datetime('now') WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn refresh_file(
        &self,
        id: i64,
        size: i64,
        mtime_ns: i64,
        fingerprint: &str,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "UPDATE book_files SET size = ?, mtime_ns = ?, fingerprint = ?,
                                   status = 'present', missing_since = NULL,
                                   last_seen_at = datetime('now')
             WHERE id = ?",
        )
        .bind(size)
        .bind(mtime_ns)
        .bind(fingerprint)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn set_file_hash(&self, id: i64, hash: &str) -> Result<(), StorageError> {
        sqlx::query("UPDATE book_files SET content_hash = ? WHERE id = ?")
            .bind(hash)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn update_file_format(&self, id: i64, format: &str) -> Result<(), StorageError> {
        sqlx::query("UPDATE book_files SET format = ? WHERE id = ?")
            .bind(format)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn set_file_present(&self, id: i64) -> Result<(), StorageError> {
        sqlx::query(
            "UPDATE book_files SET status = 'present', missing_since = NULL,
                                   last_seen_at = datetime('now')
             WHERE id = ?",
        )
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn update_file_paths(
        &self,
        id: i64,
        raw: &str,
        norm: &str,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "UPDATE book_files SET rel_path_raw = ?, rel_path_norm = ?,
                                   status = 'present', missing_since = NULL,
                                   last_seen_at = datetime('now')
             WHERE id = ?",
        )
        .bind(raw)
        .bind(norm)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn mark_missing(&self, ids: &[i64]) -> Result<u64, StorageError> {
        let mut n = 0;
        for id in ids {
            let r = sqlx::query(
                "UPDATE book_files SET status = 'missing', missing_since = datetime('now')
                 WHERE id = ? AND status = 'present'",
            )
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
            n += r.rows_affected();
        }
        Ok(n)
    }

    pub async fn find_present_by_hash(
        &self,
        collection_id: i64,
        hash: &str,
    ) -> Result<Vec<BookFileRow>, StorageError> {
        sqlx::query_as::<_, BookFileRow>(
            "SELECT * FROM book_files
             WHERE collection_id = ? AND content_hash = ? AND status = 'present'",
        )
        .bind(collection_id)
        .bind(hash)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }

    // ---- scan locking ----

    /// Claim the per-collection scan lock. Returns the new generation, or
    /// [`StorageError::Conflict`] when another scan holds it.
    pub async fn claim_scan(&self, collection_id: i64) -> Result<i64, StorageError> {
        sqlx::query(
            "INSERT INTO scanner_state (collection_id, generation, locked_until, updated_at)
             VALUES (?, 0, NULL, datetime('now'))
             ON CONFLICT (collection_id) DO NOTHING",
        )
        .bind(collection_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        let r = sqlx::query(
            "UPDATE scanner_state
             SET generation = generation + 1,
                 locked_until = datetime('now', '+15 minutes'),
                 updated_at = datetime('now')
             WHERE collection_id = ?
               AND (locked_until IS NULL OR locked_until < datetime('now'))",
        )
        .bind(collection_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        if r.rows_affected() == 0 {
            return Err(StorageError::Conflict(
                "scan already in progress".to_string(),
            ));
        }
        sqlx::query_scalar::<_, i64>("SELECT generation FROM scanner_state WHERE collection_id = ?")
            .bind(collection_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)
    }

    pub async fn release_scan(
        &self,
        collection_id: i64,
        outcome: &str,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "UPDATE scanner_state SET locked_until = NULL, last_outcome = ?,
                                      updated_at = datetime('now')
             WHERE collection_id = ?",
        )
        .bind(outcome)
        .bind(collection_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }
}

impl Db {
    // ---- fill-empty updates (Calibre importer): never overwrite a
    // non-empty value; callers check locked fields before calling. Each
    // method returns true when it wrote a value. ----

    pub async fn count_book_authors(&self, book_id: i64) -> Result<i64, StorageError> {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM book_authors WHERE book_id = ?")
            .bind(book_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)
    }

    pub async fn count_book_tags(&self, book_id: i64) -> Result<i64, StorageError> {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM book_tags WHERE book_id = ?")
            .bind(book_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)
    }

    pub async fn identifier_exists(
        &self,
        book_id: i64,
        scheme: &str,
        value: &str,
    ) -> Result<bool, StorageError> {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM identifiers WHERE book_id = ? AND scheme = ? AND value = ?",
        )
        .bind(book_id)
        .bind(scheme)
        .bind(value)
        .fetch_one(&self.pool)
        .await
        .map(|n: i64| n > 0)
        .map_err(db_err)
    }

    pub async fn ensure_field_definition(
        &self,
        key: &str,
        label: &str,
        field_type: &str,
        multi: bool,
        owner: &str,
        config_json: &str,
    ) -> Result<i64, StorageError> {
        sqlx::query(
            "INSERT OR IGNORE INTO field_definitions (key, label, type, multi, owner, config_json)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(key)
        .bind(label)
        .bind(field_type)
        .bind(multi)
        .bind(owner)
        .bind(config_json)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        sqlx::query_scalar::<_, i64>("SELECT id FROM field_definitions WHERE key = ?")
            .bind(key)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)
    }

    pub async fn has_field_value(&self, book_id: i64, field_id: i64) -> Result<bool, StorageError> {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM field_values WHERE book_id = ? AND field_id = ?",
        )
        .bind(book_id)
        .bind(field_id)
        .fetch_one(&self.pool)
        .await
        .map(|n: i64| n > 0)
        .map_err(db_err)
    }

    pub async fn insert_field_value(
        &self,
        book_id: i64,
        field_id: i64,
        value_json: &str,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "INSERT OR IGNORE INTO field_values (book_id, field_id, value_json) VALUES (?, ?, ?)",
        )
        .bind(book_id)
        .bind(field_id)
        .bind(value_json)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }

    pub async fn list_field_values(
        &self,
        book_id: i64,
    ) -> Result<Vec<FieldValueRow>, StorageError> {
        sqlx::query_as::<_, FieldValueRow>(
            "SELECT fv.book_id, fv.field_id, fv.value_json, fd.key AS field_key
             FROM field_values fv
             JOIN field_definitions fd ON fd.id = fv.field_id
             WHERE fv.book_id = ?
             ORDER BY fd.key, fv.value_json",
        )
        .bind(book_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }
}

/// Validate a JSON blob before it is stored: size-capped, valid JSON.
pub fn check_json_blob(raw: &str, max_bytes: usize) -> Result<(), StorageError> {
    if raw.len() > max_bytes {
        return Err(StorageError::Db("json blob too large".to_string()));
    }
    serde_json::from_str::<serde_json::Value>(raw)
        .map_err(|e| StorageError::Db(format!("invalid json: {e}")))?;
    Ok(())
}

/// Provenance envelope for a merge survivor: append `loser_uuids` to the
/// prior `merged_from` list (de-duplicated, prior order first, then the
/// new losers in the order supplied). Other keys in the prior object
/// (e.g. `split_from_uuid`) are preserved. A corrupt prior value is
/// replaced — provenance must never block a merge that has already
/// passed every authorization check.
pub fn provenance_with_merged_from(existing: &str, loser_uuids: &[String]) -> String {
    let mut obj = match serde_json::from_str::<serde_json::Value>(existing) {
        Ok(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    let mut merged: Vec<String> = obj
        .get("merged_from")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let mut seen: std::collections::HashSet<String> = merged.iter().cloned().collect();
    for uuid in loser_uuids {
        if seen.insert(uuid.clone()) {
            merged.push(uuid.clone());
        }
    }
    obj.insert("v".to_string(), serde_json::json!(1));
    obj.insert(
        "merged_from".to_string(),
        serde_json::Value::Array(merged.into_iter().map(serde_json::Value::String).collect()),
    );
    serde_json::Value::Object(obj).to_string()
}

/// Provenance envelope for a merge loser: add `merged_into_uuid`
/// (the survivor it was absorbed into), preserving any prior keys
/// (including a prior `merged_from` list from when the loser itself
/// was a survivor). A corrupt prior value is replaced, as in
/// [`provenance_with_merged_from`].
pub fn provenance_with_merged_into(existing: &str, survivor_uuid: &str) -> String {
    let mut obj = match serde_json::from_str::<serde_json::Value>(existing) {
        Ok(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    obj.insert("v".to_string(), serde_json::json!(1));
    obj.insert(
        "merged_into_uuid".to_string(),
        serde_json::Value::String(survivor_uuid.to_string()),
    );
    serde_json::Value::Object(obj).to_string()
}

/// File reference carried by a `user_book_state.progress_json` blob:
/// the top-level `file_id` (integer `book_files.id`) when present, else
/// the top-level `file_uuid` (string `book_files.uuid`).
/// `file_uuid` is the portable form (rowids are internal); both are
/// honoured so rows written against either spelling follow their file.
/// Anything else (missing key, wrong type, unparsable, non-object)
/// carries no file reference and must not move (fail closed).
pub fn progress_file_refs(progress_json: Option<&str>) -> (Option<i64>, Option<String>) {
    let Some(raw) = progress_json else {
        return (None, None);
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return (None, None);
    };
    let file_id = value.get("file_id").and_then(|v| v.as_i64());
    let file_uuid = value
        .get("file_uuid")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    (file_id, file_uuid)
}

// ---- row types ----

#[derive(Debug, Clone, FromRow)]
pub struct CollectionRow {
    pub id: i64,
    pub uuid: String,
    pub name: String,
    pub root_path: String,
    pub mode: String,
    pub follow_symlinks: bool,
    pub scan_interval_secs: Option<i64>,
    pub settings_json: String,
    pub owner_user_id: Option<String>,
    pub created_at: String,
}

impl CollectionRow {
    pub fn into_domain(self) -> Result<Collection, StorageError> {
        let parse = |s: &str, what: &str| {
            s.parse::<uuid::Uuid>()
                .map_err(|_| StorageError::Corrupt(format!("bad {what} uuid")))
        };
        Ok(Collection {
            uuid: parse(&self.uuid, "collection")?,
            name: self.name,
            root_path: self.root_path,
            mode: match self.mode.as_str() {
                "managed" => CollectionMode::Managed,
                _ => CollectionMode::Readonly,
            },
            follow_symlinks: self.follow_symlinks,
            owner_user_id: self.owner_user_id.map(|s| parse(&s, "owner")).transpose()?,
        })
    }
}

/// One readable collection + access level + post-filter present-book count.
#[derive(Debug, Clone, FromRow)]
pub struct VisibleCollection {
    pub id: i64,
    pub uuid: String,
    pub name: String,
    pub root_path: String,
    pub mode: String,
    pub follow_symlinks: bool,
    pub scan_interval_secs: Option<i64>,
    pub settings_json: String,
    pub owner_user_id: Option<String>,
    pub created_at: String,
    pub level: String,
    pub book_count: i64,
}

/// One book from the authz-filtered list (names already joined).
#[derive(Debug, Clone, FromRow)]
pub struct VisibleBookRow {
    pub id: i64,
    pub uuid: String,
    pub title: String,
    pub title_sort: String,
    pub series_name: Option<String>,
    pub series_index: Option<f64>,
    pub publisher_name: Option<String>,
    pub pubdate: Option<String>,
    pub language: Option<String>,
    pub source_rating: Option<i64>,
    pub authors: Option<String>,
    /// Raw stored relative path of the first `present` file the caller
    /// may read (filter-then-first in SQL, same `collection_access` rule
    /// as the list filter — never a global pick), `None` when the caller
    /// can read no file of the book. The server turns this into the
    /// `file_name` basename; the raw path is never exposed.
    pub first_file_rel_path_raw: Option<String>,
}

/// One readable present file of a visible book (detail file list).
#[derive(Debug, Clone, FromRow)]
pub struct VisibleBookFileRow {
    pub id: i64,
    pub format: String,
    pub size: i64,
    pub rel_path_raw: String,
}

/// One downloadable file row plus its collection's on-disk root.
#[derive(Debug, Clone, FromRow)]
pub struct VisibleDownloadRow {
    pub file_id: i64,
    pub book_id: i64,
    pub collection_id: i64,
    pub rel_path_raw: String,
    pub rel_path_norm: String,
    pub format: String,
    pub size: i64,
    pub root_path: String,
    pub follow_symlinks: bool,
}

/// Cover asset the actor may read (`asset_path` is the content-addressed
/// cache file name under `<data_dir>/cache`, never a server path).
#[derive(Debug, Clone, FromRow)]
pub struct VisibleCoverRow {
    pub book_id: i64,
    pub asset_path: String,
}

/// One search hit: the visible-book columns plus FTS rank + snippet.
#[derive(Debug, Clone, FromRow)]
pub struct SearchRow {
    pub uuid: String,
    pub title: String,
    pub title_sort: String,
    pub series_name: Option<String>,
    pub series_index: Option<f64>,
    pub publisher_name: Option<String>,
    pub pubdate: Option<String>,
    pub language: Option<String>,
    pub source_rating: Option<i64>,
    pub authors: Option<String>,
    /// Same filter-then-first raw path as
    /// [`VisibleBookRow::first_file_rel_path_raw`]: the first `present`
    /// file the caller may read, `None` when none is readable.
    pub first_file_rel_path_raw: Option<String>,
    pub rank: f64,
    pub snippet: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct FacetCount {
    pub name: String,
    pub count: i64,
}

/// Facet aggregates over the whole post-filter search match set.
#[derive(Debug, Clone, Default)]
pub struct SearchFacets {
    pub authors: Vec<FacetCount>,
    pub series: Vec<FacetCount>,
    pub languages: Vec<FacetCount>,
    pub formats: Vec<FacetCount>,
}

#[derive(Debug, Clone, FromRow)]
pub struct MissingRow {
    pub book_uuid: String,
    pub title: String,
    pub file_id: i64,
    pub rel_path_raw: String,
    pub missing_since: Option<String>,
    pub collection_uuid: String,
    pub collection_name: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct DuplicateFileRow {
    pub book_uuid: String,
    pub title: String,
    pub file_id: i64,
    pub rel_path_raw: String,
    pub format: String,
    pub collection_uuid: String,
    pub collection_name: String,
}

#[derive(Debug, Clone)]
pub struct DuplicateGroup {
    pub content_hash: String,
    pub book_count: i64,
    pub files: Vec<DuplicateFileRow>,
}

#[derive(Debug, Clone, FromRow)]
pub struct ShelfRow {
    pub id: i64,
    pub uuid: String,
    pub user_id: i64,
    pub name: String,
    pub shared: bool,
}

#[derive(Debug, Clone, FromRow)]
pub struct ShelfWithCount {
    pub id: i64,
    pub uuid: String,
    pub user_id: i64,
    pub name: String,
    pub shared: bool,
    pub book_count: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShelfBookAdd {
    Added,
    ShelfNotFound,
    BookNotVisible,
}

/// One `user_book_state` row (per-user rating/progress on a book).
/// `updated_at` is ISO-8601 UTC text (`datetime('now')`); lexicographic
/// comparison is chronological. Merge keeps the most-recent row per
/// user; split moves the row only when `progress_json` names a file
/// that moves (see `Tx::split_book`).
#[derive(Debug, Clone, FromRow)]
pub struct UserBookStateRow {
    pub user_id: i64,
    pub book_id: i64,
    pub status: Option<String>,
    pub rating: Option<i64>,
    pub progress_json: Option<String>,
    pub updated_at: String,
}

/// One `shelf_books` membership (shelf + book + position).
#[derive(Debug, Clone, FromRow)]
pub struct ShelfBookRow {
    pub shelf_id: i64,
    pub book_id: i64,
    pub position: i64,
}

/// One `book_assets` row (cover etc.). `source_file_id` is the file the
/// asset was derived from (`NULL` = no provenance, never served).
#[derive(Debug, Clone, FromRow)]
pub struct BookAssetRow {
    pub book_id: i64,
    pub kind: String,
    pub variant: String,
    pub path: String,
    pub source_file_id: Option<i64>,
}

/// Metadata resolved by the server for a merge survivor (conflict rule
/// computed outside storage: Calibre-locked wins, else most-recent,
/// empty never beats non-empty). `authors`/`tags` are the full
/// replacement lists, `identifiers` the full replacement pairs, and
/// `locked_json` the union of every merged book's locked fields as a
/// JSON array. Storage applies it verbatim.
#[derive(Debug, Clone)]
pub struct MergeResolved {
    pub title: String,
    pub title_sort: String,
    pub series: Option<String>,
    pub series_index: Option<f64>,
    pub publisher: Option<String>,
    pub pubdate: Option<String>,
    pub language: Option<String>,
    pub description: Option<String>,
    pub source_rating: Option<i64>,
    pub authors: Vec<String>,
    pub tags: Vec<String>,
    pub identifiers: Vec<(String, String)>,
    pub locked_json: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct BookRow {
    pub id: i64,
    pub uuid: String,
    pub title: String,
    pub title_sort: String,
    pub series_id: Option<i64>,
    pub series_index: Option<f64>,
    pub publisher_id: Option<i64>,
    pub pubdate: Option<String>,
    pub language: Option<String>,
    pub description: Option<String>,
    pub source_rating: Option<i64>,
    pub hidden: bool,
    pub metadata_locked_json: String,
    /// Provenance envelope (migration 0005): merge survivor
    /// `{"v":1,"merged_from":[...]}`, merge loser
    /// `{"v":1,"merged_into_uuid":"..."}`, split product
    /// `{"v":1,"split_from_uuid":"..."}`, otherwise `{"v":1}`.
    pub provenance_json: String,
    pub added_at: String,
    pub updated_at: String,
}

impl BookRow {
    pub fn into_domain(
        self,
        series: Option<String>,
        publisher: Option<String>,
    ) -> Result<Book, StorageError> {
        let parse = |s: &str| {
            s.parse::<uuid::Uuid>()
                .map_err(|_| StorageError::Corrupt("bad book uuid".to_string()))
        };
        Ok(Book {
            uuid: parse(&self.uuid)?,
            title: self.title,
            title_sort: self.title_sort,
            series,
            series_index: self.series_index,
            publisher,
            pubdate: self.pubdate,
            language: self.language,
            description: self.description,
            source_rating: self.source_rating.map(|r| r as i32),
        })
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct BookFileRow {
    pub id: i64,
    pub uuid: String,
    pub book_id: i64,
    pub collection_id: i64,
    pub rel_path_raw: String,
    pub rel_path_norm: String,
    pub format: String,
    pub size: i64,
    pub mtime_ns: i64,
    pub fingerprint: String,
    pub content_hash: Option<String>,
    pub status: String,
    pub last_seen_at: String,
    pub missing_since: Option<String>,
}

impl BookFileRow {
    pub fn into_domain(
        self,
        book_uuid: &str,
        collection_uuid: &str,
    ) -> Result<BookFile, StorageError> {
        let parse = |s: &str, what: &str| {
            s.parse::<uuid::Uuid>()
                .map_err(|_| StorageError::Corrupt(format!("bad {what} uuid")))
        };
        let format = match self.format.as_str() {
            "epub" => FileFormat::Epub,
            "mobi" => FileFormat::Mobi,
            "azw3" => FileFormat::Azw3,
            other => return Err(StorageError::Corrupt(format!("bad format {other}"))),
        };
        let status = match self.status.as_str() {
            "missing" => FileStatus::Missing,
            _ => FileStatus::Present,
        };
        Ok(BookFile {
            uuid: parse(&self.uuid, "file")?,
            book_uuid: parse(book_uuid, "book")?,
            collection_uuid: parse(collection_uuid, "collection")?,
            rel_path_raw: self.rel_path_raw,
            rel_path_norm: self.rel_path_norm,
            format,
            size: self.size as u64,
            mtime_ns: self.mtime_ns as i128,
            fingerprint: self.fingerprint,
            content_hash: self.content_hash,
            status,
        })
    }
}

impl Db {
    // ---- outbox (durable events; dispatcher delivers + acks) ----

    pub async fn outbox_claim(
        &self,
        limit: i64,
        lease_secs: i64,
        claim: &str,
    ) -> Result<Vec<OutboxRow>, StorageError> {
        sqlx::query(
            "UPDATE outbox
             SET claim = ?, claimed_until = datetime('now', '+' || ? || ' seconds'), attempts = attempts + 1
             WHERE id IN (
               SELECT id FROM outbox
               WHERE delivered_at IS NULL
                 AND (claimed_until IS NULL OR claimed_until < datetime('now'))
               ORDER BY created_at
               LIMIT ?
             )",
        )
        .bind(claim)
        .bind(lease_secs)
        .bind(limit)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        sqlx::query_as::<_, OutboxRow>("SELECT * FROM outbox WHERE claim = ?")
            .bind(claim)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
    }

    pub async fn outbox_ack(&self, id: i64) -> Result<(), StorageError> {
        sqlx::query("UPDATE outbox SET delivered_at = datetime('now'), claim = NULL WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// Read-only poll for SSE: the next `limit` rows with `id > after_id`,
    /// ordered by `id`. Never claims or acks — the dispatcher/webhooks own
    /// delivery state; SSE is a filtered fan-out that must remain
    /// replayable via `Last-Event-ID` (see `crates/server/src/events.rs`).
    pub async fn outbox_since(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<OutboxRow>, StorageError> {
        sqlx::query_as::<_, OutboxRow>("SELECT * FROM outbox WHERE id > ? ORDER BY id LIMIT ?")
            .bind(after_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
    }

    /// Highest outbox id, or 0 when empty. Initial cursor for SSE
    /// connections that present no (or an unusable) `Last-Event-ID`:
    /// only events after connect are delivered and the client resyncs
    /// via REST.
    pub async fn outbox_max_id(&self) -> Result<i64, StorageError> {
        sqlx::query_scalar::<_, i64>("SELECT COALESCE(MAX(id), 0) FROM outbox")
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)
    }

    // ---- jobs (persistent queue with leases) ----

    pub async fn enqueue_job(
        &self,
        kind: &str,
        idempotency_key: &str,
        payload_json: &str,
        priority: i64,
        max_attempts: i64,
        delay_secs: i64,
    ) -> Result<JobRow, StorageError> {
        sqlx::query(
            "INSERT INTO jobs (kind, idempotency_key, payload_json, priority, max_attempts, run_after)
             VALUES (?, ?, ?, ?, ?, datetime('now', '+' || ? || ' seconds'))
             ON CONFLICT (idempotency_key) DO NOTHING",
        )
        .bind(kind)
        .bind(idempotency_key)
        .bind(payload_json)
        .bind(priority)
        .bind(max_attempts)
        .bind(delay_secs)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        sqlx::query_as::<_, JobRow>("SELECT * FROM jobs WHERE idempotency_key = ?")
            .bind(idempotency_key)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)
    }

    pub async fn get_job(&self, id: i64) -> Result<JobRow, StorageError> {
        sqlx::query_as::<_, JobRow>("SELECT * FROM jobs WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("job id {id}")))
    }

    /// Atomically claim the highest-priority due job of the given kinds.
    pub async fn claim_job(
        &self,
        kinds: &[&str],
        lease_secs: i64,
        claim: &str,
    ) -> Result<Option<JobRow>, StorageError> {
        use sqlx::QueryBuilder;
        let mut qb = QueryBuilder::<sqlx::Sqlite>::new(
            "UPDATE jobs SET state = 'running',
                 lease_until = datetime('now', '+' || ",
        );
        qb.push_bind(lease_secs);
        qb.push(" || ' seconds'), worker_claim = ");
        qb.push_bind(claim);
        qb.push(", started_at = COALESCE(started_at, datetime('now')) WHERE id = (SELECT id FROM jobs WHERE state = 'queued' AND run_after <= datetime('now') AND (lease_until IS NULL OR lease_until < datetime('now')) AND kind IN (");
        let mut sep = qb.separated(", ");
        for k in kinds {
            sep.push_bind(*k);
        }
        sep.push_unseparated(") ORDER BY priority DESC, id LIMIT 1) RETURNING *");
        qb.build_query_as::<JobRow>()
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)
    }

    pub async fn heartbeat_job(&self, id: i64, lease_secs: i64) -> Result<(), StorageError> {
        sqlx::query(
            "UPDATE jobs SET lease_until = datetime('now', '+' || ? || ' seconds')
             WHERE id = ? AND state = 'running'",
        )
        .bind(lease_secs)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn complete_job(&self, id: i64) -> Result<(), StorageError> {
        sqlx::query(
            "UPDATE jobs SET state = 'done', finished_at = datetime('now'),
                             lease_until = NULL, worker_claim = NULL
             WHERE id = ?",
        )
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    /// Record a failure. Retryable errors requeue with backoff until the
    /// attempt budget is spent; then the job goes to the dead-letter state.
    pub async fn fail_job(
        &self,
        id: i64,
        error: &str,
        retryable: bool,
        backoff_secs: i64,
    ) -> Result<(), StorageError> {
        let job = self.get_job(id).await?;
        if retryable && job.attempts + 1 < job.max_attempts {
            sqlx::query(
                "UPDATE jobs SET state = 'queued', attempts = attempts + 1, error = ?,
                                 run_after = datetime('now', '+' || ? || ' seconds'),
                                 lease_until = NULL, worker_claim = NULL
                 WHERE id = ?",
            )
            .bind(error)
            .bind(backoff_secs)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        } else {
            sqlx::query(
                "UPDATE jobs SET state = 'dead', error = ?, finished_at = datetime('now'),
                                 lease_until = NULL, worker_claim = NULL
                 WHERE id = ?",
            )
            .bind(error)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        }
        Ok(())
    }

    pub async fn cancel_job(&self, id: i64) -> Result<(), StorageError> {
        sqlx::query("UPDATE jobs SET state = 'cancelled', finished_at = datetime('now') WHERE id = ? AND state = 'queued'")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// Startup recovery: jobs whose worker died (lease expired) go back to queued.
    pub async fn recover_crashed(&self) -> Result<u64, StorageError> {
        let r = sqlx::query(
            "UPDATE jobs SET state = 'queued', lease_until = NULL, worker_claim = NULL
             WHERE state = 'running' AND (lease_until IS NULL OR lease_until < datetime('now'))",
        )
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected())
    }

    pub async fn list_jobs(
        &self,
        state: Option<&str>,
        limit: i64,
    ) -> Result<Vec<JobRow>, StorageError> {
        match state {
            Some(s) => sqlx::query_as::<_, JobRow>(
                "SELECT * FROM jobs WHERE state = ? ORDER BY priority DESC, id LIMIT ?",
            )
            .bind(s)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err),
            None => {
                sqlx::query_as::<_, JobRow>("SELECT * FROM jobs ORDER BY priority DESC, id LIMIT ?")
                    .bind(limit)
                    .fetch_all(&self.pool)
                    .await
                    .map_err(db_err)
            }
        }
    }

    // ---- full-text search (derived index; relational tables are truth) ----

    pub async fn reindex_fts(&self) -> Result<u64, StorageError> {
        sqlx::query("DELETE FROM books_fts")
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        let r = sqlx::query(
            "INSERT INTO books_fts (rowid, title, authors, series, tags, description)
             SELECT b.id,
                    b.title,
                    COALESCE((SELECT group_concat(a.name, ' ') FROM book_authors ba JOIN authors a ON a.id = ba.author_id WHERE ba.book_id = b.id), ''),
                    COALESCE((SELECT s.name FROM series s WHERE s.id = b.series_id), ''),
                    COALESCE((SELECT group_concat(t.name, ' ') FROM book_tags bt JOIN tags t ON t.id = bt.tag_id WHERE bt.book_id = b.id), ''),
                    COALESCE(b.description, '')
             FROM books b",
        )
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected())
    }

    /// Search visible books. Callers pass collection ids the actor may read;
    /// an empty list matches nothing (never default to all).
    pub async fn search_books(
        &self,
        collection_ids: &[i64],
        query: &str,
        limit: i64,
    ) -> Result<Vec<SearchHit>, StorageError> {
        use sqlx::QueryBuilder;
        if collection_ids.is_empty() {
            return Ok(Vec::new());
        }
        let Some(fts) = fts_escape(query) else {
            return Ok(Vec::new());
        };
        let mut qb = QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT b.id AS book_id, b.title AS title, bm25(books_fts) AS rank,
                    snippet(books_fts, 4, '', '', ' … ', 24) AS snippet
             FROM books_fts
             JOIN books b ON b.id = books_fts.rowid
             WHERE books_fts MATCH ",
        );
        qb.push_bind(fts);
        qb.push(" AND EXISTS (SELECT 1 FROM book_files bf WHERE bf.book_id = b.id AND bf.status = 'present' AND bf.collection_id IN (");
        let mut sep = qb.separated(", ");
        for cid in collection_ids {
            sep.push_bind(*cid);
        }
        sep.push_unseparated(")) ORDER BY rank LIMIT ");
        qb.push_bind(limit);
        qb.build_query_as::<SearchHit>()
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
    }
}

/// A single SQLite transaction: every scan commit lands books, files and
/// outbox events atomically. `&mut *tx` is the sqlx executor; the SQL
/// mirrors the `Db` methods above statement for statement.
pub struct Tx<'c> {
    tx: sqlx::Transaction<'c, sqlx::Sqlite>,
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

    async fn ensure_named(
        &mut self,
        insert_sql: &'static str,
        select_sql: &'static str,
        name: &str,
        sort: &str,
    ) -> Result<i64, StorageError> {
        sqlx::query(insert_sql)
            .bind(name)
            .bind(sort)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        sqlx::query_scalar::<_, i64>(select_sql)
            .bind(name)
            .fetch_one(&mut *self.tx)
            .await
            .map_err(db_err)
    }

    pub async fn ensure_author(&mut self, name: &str) -> Result<i64, StorageError> {
        self.ensure_named(
            "INSERT OR IGNORE INTO authors (name, sort) VALUES (?, ?)",
            "SELECT id FROM authors WHERE name = ?",
            name,
            name,
        )
        .await
    }

    pub async fn ensure_series(&mut self, name: &str) -> Result<i64, StorageError> {
        self.ensure_named(
            "INSERT OR IGNORE INTO series (name, sort) VALUES (?, ?)",
            "SELECT id FROM series WHERE name = ?",
            name,
            name,
        )
        .await
    }

    pub async fn ensure_tag(&mut self, name: &str) -> Result<i64, StorageError> {
        sqlx::query("INSERT OR IGNORE INTO tags (name) VALUES (?)")
            .bind(name)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        sqlx::query_scalar::<_, i64>("SELECT id FROM tags WHERE name = ?")
            .bind(name)
            .fetch_one(&mut *self.tx)
            .await
            .map_err(db_err)
    }

    pub async fn ensure_publisher(&mut self, name: &str) -> Result<i64, StorageError> {
        sqlx::query("INSERT OR IGNORE INTO publishers (name) VALUES (?)")
            .bind(name)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        sqlx::query_scalar::<_, i64>("SELECT id FROM publishers WHERE name = ?")
            .bind(name)
            .fetch_one(&mut *self.tx)
            .await
            .map_err(db_err)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn insert_book(
        &mut self,
        title: &str,
        title_sort: &str,
        series: Option<&str>,
        series_index: Option<f64>,
        publisher: Option<&str>,
        language: Option<&str>,
        description: Option<&str>,
    ) -> Result<BookRow, StorageError> {
        let series_id = match series {
            Some(s) if !s.is_empty() => Some(self.ensure_series(s).await?),
            _ => None,
        };
        let publisher_id = match publisher {
            Some(p) if !p.is_empty() => Some(self.ensure_publisher(p).await?),
            _ => None,
        };
        let uuid = new_uuid();
        let id = sqlx::query(
            "INSERT INTO books (uuid, title, title_sort, series_id, series_index,
                                publisher_id, language, description)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&uuid)
        .bind(title)
        .bind(title_sort)
        .bind(series_id)
        .bind(series_index)
        .bind(publisher_id)
        .bind(language)
        .bind(description)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?
        .last_insert_rowid();
        self.get_book(id).await
    }

    pub async fn get_book(&mut self, id: i64) -> Result<BookRow, StorageError> {
        sqlx::query_as::<_, BookRow>("SELECT * FROM books WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *self.tx)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("book id {id}")))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_book_metadata(
        &mut self,
        id: i64,
        title: &str,
        title_sort: &str,
        series: Option<&str>,
        series_index: Option<f64>,
        publisher: Option<&str>,
        language: Option<&str>,
        description: Option<&str>,
    ) -> Result<(), StorageError> {
        let series_id = match series {
            Some(s) if !s.is_empty() => Some(self.ensure_series(s).await?),
            _ => None,
        };
        let publisher_id = match publisher {
            Some(p) if !p.is_empty() => Some(self.ensure_publisher(p).await?),
            _ => None,
        };
        sqlx::query(
            "UPDATE books SET title = ?, title_sort = ?, series_id = ?,
                              series_index = ?, publisher_id = ?, language = ?,
                              description = ?, updated_at = datetime('now')
             WHERE id = ?",
        )
        .bind(title)
        .bind(title_sort)
        .bind(series_id)
        .bind(series_index)
        .bind(publisher_id)
        .bind(language)
        .bind(description)
        .bind(id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    /// Transactional variant of [`Db::patch_book_metadata`] (bulk edits
    /// land atomically with their outbox audit event).
    #[allow(clippy::too_many_arguments)]
    pub async fn patch_book_metadata(
        &mut self,
        id: i64,
        title: &str,
        title_sort: &str,
        series: Option<&str>,
        series_index: Option<f64>,
        publisher: Option<&str>,
        pubdate: Option<&str>,
        language: Option<&str>,
        description: Option<&str>,
        source_rating: Option<i64>,
    ) -> Result<(), StorageError> {
        let series_id = match series {
            Some(s) if !s.is_empty() => Some(self.ensure_series(s).await?),
            _ => None,
        };
        let publisher_id = match publisher {
            Some(p) if !p.is_empty() => Some(self.ensure_publisher(p).await?),
            _ => None,
        };
        sqlx::query(
            "UPDATE books SET title = ?, title_sort = ?, series_id = ?,
                              series_index = ?, publisher_id = ?, pubdate = ?,
                              language = ?, description = ?, source_rating = ?,
                              updated_at = datetime('now')
             WHERE id = ?",
        )
        .bind(title)
        .bind(title_sort)
        .bind(series_id)
        .bind(series_index)
        .bind(publisher_id)
        .bind(pubdate)
        .bind(language)
        .bind(description)
        .bind(source_rating)
        .bind(id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    /// Execute a merge (plan section 11) inside this transaction.
    /// Unguarded: the server has already established visibility and
    /// write-on-every-affected-collection for every involved book
    /// (any failure is a generic `not_editable` before any write, so a
    /// rejected merge commits nothing). What runs here, atomically:
    /// survivor scalars/relations replaced with the server-resolved
    /// [`MergeResolved`], unioned locked fields, `field_values` copied,
    /// assets copied (survivor's own `(kind, variant)` wins), shelves
    /// unioned, per-user state moved for the server-picked
    /// most-recent winners (`user_state_winners`: `(user_id,
    /// donor_book_id)` — the donor row is re-pointed at the survivor
    /// after deleting the survivor's older row; losing rows stay on
    /// the hidden losers), every file of every loser re-pointed at the
    /// survivor, survivor provenance accumulating `merged_from`, and
    /// losers hidden + stamped `merged_into_uuid`.
    pub async fn merge_books(
        &mut self,
        survivor_id: i64,
        loser_ids: &[i64],
        loser_uuids: &[String],
        resolved: &MergeResolved,
        user_state_winners: &[(i64, i64)],
    ) -> Result<(), StorageError> {
        if loser_ids.is_empty() || loser_ids.len() != loser_uuids.len() {
            return Err(StorageError::InvalidInput(
                "merge needs at least one loser with a uuid".to_string(),
            ));
        }
        let survivor_uuid = self.get_book(survivor_id).await?.uuid;
        // Survivor metadata + locked-field union.
        self.patch_book_metadata(
            survivor_id,
            &resolved.title,
            &resolved.title_sort,
            resolved.series.as_deref(),
            resolved.series_index,
            resolved.publisher.as_deref(),
            resolved.pubdate.as_deref(),
            resolved.language.as_deref(),
            resolved.description.as_deref(),
            resolved.source_rating,
        )
        .await?;
        self.replace_book_authors(survivor_id, &resolved.authors)
            .await?;
        self.replace_book_tags(survivor_id, &resolved.tags).await?;
        self.replace_book_identifiers(survivor_id, &resolved.identifiers)
            .await?;
        sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
            .bind(&resolved.locked_json)
            .bind(survivor_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        // Custom field values follow the survivor (deduped by PK).
        for loser_id in loser_ids {
            sqlx::query(
                "INSERT OR IGNORE INTO field_values (book_id, field_id, value_json)
                 SELECT ?, field_id, value_json FROM field_values WHERE book_id = ?",
            )
            .bind(survivor_id)
            .bind(loser_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        }
        // Assets: survivor's own (kind, variant) wins; losers fill gaps
        // in listed order (DO NOTHING on conflict).
        for loser_id in loser_ids {
            sqlx::query(
                "INSERT OR IGNORE INTO book_assets (book_id, kind, variant, path, source_file_id)
                 SELECT ?, kind, variant, path, source_file_id
                   FROM book_assets WHERE book_id = ?",
            )
            .bind(survivor_id)
            .bind(loser_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        }
        // Shelves are unioned: every shelf that held a loser now holds
        // the survivor too (appended at the end; already-present is a
        // no-op). Loser rows are kept (the losers are hidden, so they
        // drop out of every visible shelf read; unhiding would restore
        // them — provenance, not deletion).
        for loser_id in loser_ids {
            let shelf_ids: Vec<i64> = sqlx::query_scalar(
                "SELECT shelf_id FROM shelf_books WHERE book_id = ? ORDER BY position",
            )
            .bind(loser_id)
            .fetch_all(&mut *self.tx)
            .await
            .map_err(db_err)?;
            for shelf_id in shelf_ids {
                sqlx::query(
                    "INSERT OR IGNORE INTO shelf_books (shelf_id, book_id, position)
                     SELECT ?, ?, COALESCE((SELECT MAX(position) FROM shelf_books WHERE shelf_id = ?), -1) + 1",
                )
                .bind(shelf_id)
                .bind(survivor_id)
                .bind(shelf_id)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
            }
        }
        // Per-user state: most-recent-wins rows move to the survivor.
        for (user_id, donor_id) in user_state_winners {
            sqlx::query("DELETE FROM user_book_state WHERE user_id = ? AND book_id = ?")
                .bind(user_id)
                .bind(survivor_id)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
            sqlx::query("UPDATE user_book_state SET book_id = ? WHERE user_id = ? AND book_id = ?")
                .bind(survivor_id)
                .bind(user_id)
                .bind(donor_id)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
        }
        // Every file joins the survivor (collection_id unchanged).
        for loser_id in loser_ids {
            sqlx::query("UPDATE book_files SET book_id = ? WHERE book_id = ?")
                .bind(survivor_id)
                .bind(loser_id)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
        }
        // Provenance + hide losers.
        let prior = self.get_book(survivor_id).await?.provenance_json;
        let provenance = provenance_with_merged_from(&prior, loser_uuids);
        sqlx::query("UPDATE books SET provenance_json = ? WHERE id = ?")
            .bind(&provenance)
            .bind(survivor_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        for (loser_id, _uuid) in loser_ids.iter().zip(loser_uuids.iter()) {
            let loser_prior = self.get_book(*loser_id).await?.provenance_json;
            let loser_provenance = provenance_with_merged_into(&loser_prior, &survivor_uuid);
            sqlx::query(
                "UPDATE books SET hidden = 1, provenance_json = ?, updated_at = datetime('now')
                 WHERE id = ?",
            )
            .bind(&loser_provenance)
            .bind(loser_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        }
        Ok(())
    }

    /// Execute a split (plan section 11) inside this transaction.
    /// Unguarded: the server has already established visibility and
    /// write-on-every-affected-collection for the source book and that
    /// every named file is a `present` file of the source with at least
    /// one `present` file remaining. Re-validated here (fail closed):
    /// unknown/foreign/missing files or a split that would leave the
    /// source with no `present` file are [`StorageError::InvalidInput`]
    /// (callers answer the generic `not_editable`); only the listed
    /// `present` files move.
    ///
    /// The new book copies the source's scalars, locked fields,
    /// relations, and custom field values; assets whose
    /// `source_file_id` moves are transferred (assets with `NULL`
    /// provenance stay on the source); shelves do *not* move (the book
    /// the user shelved is the source); per-user state moves only when
    /// its `progress_json` names a moving file (`file_id`/`file_uuid`,
    /// see [`progress_file_refs`]) — the whole row (status + rating +
    /// progress) follows the file actually read, and rows with no file
    /// reference stay on the source.
    pub async fn split_book(
        &mut self,
        source_id: i64,
        file_ids: &[i64],
    ) -> Result<i64, StorageError> {
        // De-duplicate defensively: the server dedupes first, but a
        // duplicated id must not corrupt the remaining-file count.
        let mut file_ids: Vec<i64> = file_ids.to_vec();
        let mut seen = std::collections::HashSet::new();
        file_ids.retain(|id| seen.insert(*id));
        if file_ids.is_empty() {
            return Err(StorageError::InvalidInput(
                "split needs at least one file".to_string(),
            ));
        }
        let source = self.get_book(source_id).await?;
        // Re-validate the file partition: every listed file must be a
        // present file of the source, and the source must keep one.
        let all_files: Vec<BookFileRow> = sqlx::query_as::<_, BookFileRow>(
            "SELECT * FROM book_files WHERE book_id = ? ORDER BY id",
        )
        .bind(source_id)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(db_err)?;
        let present: Vec<&BookFileRow> =
            all_files.iter().filter(|f| f.status == "present").collect();
        if present.is_empty() {
            return Err(StorageError::InvalidInput(
                "source has no present files".to_string(),
            ));
        }
        for file_id in &file_ids {
            if !present.iter().any(|f| f.id == *file_id) {
                return Err(StorageError::InvalidInput(
                    "split file is not a present file of the source".to_string(),
                ));
            }
        }
        if (present.len() - file_ids.len()) < 1 {
            return Err(StorageError::InvalidInput(
                "split must leave at least one present file on the source".to_string(),
            ));
        }
        // New book: exact copy of the source scalars + locks, stamped
        // with split provenance.
        let new_uuid = new_uuid();
        let provenance = serde_json::json!({"v": 1, "split_from_uuid": source.uuid}).to_string();
        let new_id = sqlx::query(
            "INSERT INTO books (uuid, title, title_sort, series_id, series_index,
                                publisher_id, pubdate, language, description,
                                source_rating, hidden, metadata_locked_json, provenance_json)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)",
        )
        .bind(&new_uuid)
        .bind(&source.title)
        .bind(&source.title_sort)
        .bind(source.series_id)
        .bind(source.series_index)
        .bind(source.publisher_id)
        .bind(&source.pubdate)
        .bind(&source.language)
        .bind(&source.description)
        .bind(source.source_rating)
        .bind(&source.metadata_locked_json)
        .bind(&provenance)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?
        .last_insert_rowid();
        // Relations + custom fields are copied (not moved): both books
        // describe the same content, so both keep them.
        sqlx::query(
            "INSERT OR IGNORE INTO book_authors (book_id, author_id, position)
             SELECT ?, author_id, position FROM book_authors WHERE book_id = ?",
        )
        .bind(new_id)
        .bind(source_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        sqlx::query(
            "INSERT OR IGNORE INTO book_tags (book_id, tag_id)
             SELECT ?, tag_id FROM book_tags WHERE book_id = ?",
        )
        .bind(new_id)
        .bind(source_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        sqlx::query(
            "INSERT OR IGNORE INTO identifiers (book_id, scheme, value)
             SELECT ?, scheme, value FROM identifiers WHERE book_id = ?",
        )
        .bind(new_id)
        .bind(source_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        sqlx::query(
            "INSERT OR IGNORE INTO field_values (book_id, field_id, value_json)
             SELECT ?, field_id, value_json FROM field_values WHERE book_id = ?",
        )
        .bind(new_id)
        .bind(source_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        // Assets whose source file moves are transferred; the rest stay
        // (NULL provenance stays: never duplicate an unprovenanced
        // asset onto both books).
        let assets: Vec<BookAssetRow> = sqlx::query_as::<_, BookAssetRow>(
            "SELECT book_id, kind, variant, path, source_file_id
               FROM book_assets WHERE book_id = ?",
        )
        .bind(source_id)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(db_err)?;
        for asset in assets {
            let Some(src_file) = asset.source_file_id else {
                continue;
            };
            if !file_ids.contains(&src_file) {
                continue;
            }
            sqlx::query(
                "INSERT OR IGNORE INTO book_assets (book_id, kind, variant, path, source_file_id)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(new_id)
            .bind(&asset.kind)
            .bind(&asset.variant)
            .bind(&asset.path)
            .bind(src_file)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
            sqlx::query("DELETE FROM book_assets WHERE book_id = ? AND kind = ? AND variant = ?")
                .bind(source_id)
                .bind(&asset.kind)
                .bind(&asset.variant)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
        }
        // Move the listed files.
        for file_id in &file_ids {
            sqlx::query("UPDATE book_files SET book_id = ? WHERE id = ? AND book_id = ?")
                .bind(new_id)
                .bind(file_id)
                .bind(source_id)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
        }
        // Per-user state follows the file actually read: only rows whose
        // progress names a moving file (id or uuid) are re-pointed.
        let moving_ids: std::collections::HashSet<i64> = file_ids.iter().copied().collect();
        let moving_uuids: std::collections::HashSet<String> = all_files
            .iter()
            .filter(|f| moving_ids.contains(&f.id))
            .map(|f| f.uuid.clone())
            .collect();
        let states: Vec<UserBookStateRow> = sqlx::query_as::<_, UserBookStateRow>(
            "SELECT user_id, book_id, status, rating, progress_json, updated_at
               FROM user_book_state WHERE book_id = ?",
        )
        .bind(source_id)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(db_err)?;
        for state in states {
            let (file_id, file_uuid) = progress_file_refs(state.progress_json.as_deref());
            let follows = file_id.is_some_and(|id| moving_ids.contains(&id))
                || file_uuid.is_some_and(|u| moving_uuids.contains(&u));
            if follows {
                sqlx::query(
                    "UPDATE user_book_state SET book_id = ? WHERE user_id = ? AND book_id = ?",
                )
                .bind(new_id)
                .bind(state.user_id)
                .bind(source_id)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
            }
        }
        // Shelves intentionally untouched: the shelved book is the
        // source (the book the user interacted with).
        Ok(new_id)
    }

    /// Full relation replacement for the HTTP edit path (authors).
    /// Replaces the book's author set with `names` in order (position =
    /// index). An empty slice clears all authors. Callers (server) check
    /// visibility, write access, and locked fields before calling; this
    /// method itself is unguarded. FTS is kept in sync by the
    /// `book_authors` triggers.
    pub async fn replace_book_authors(
        &mut self,
        book_id: i64,
        names: &[String],
    ) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM book_authors WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        for (pos, name) in names
            .iter()
            .enumerate()
            .map(|(i, n)| (i as i64, n.trim()))
            .filter(|(_, n)| !n.is_empty())
        {
            let aid = self.ensure_author(name).await?;
            sqlx::query(
                "INSERT OR IGNORE INTO book_authors (book_id, author_id, position) VALUES (?, ?, ?)",
            )
            .bind(book_id)
            .bind(aid)
            .bind(pos)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        }
        Ok(())
    }

    /// Full relation replacement for the HTTP edit path (tags). Same
    /// replace semantics as [`Self::replace_book_authors`]; tags carry
    /// no position, so order at rest is by name.
    pub async fn replace_book_tags(
        &mut self,
        book_id: i64,
        names: &[String],
    ) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM book_tags WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        for name in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
            let tid = self.ensure_tag(name).await?;
            sqlx::query("INSERT OR IGNORE INTO book_tags (book_id, tag_id) VALUES (?, ?)")
                .bind(book_id)
                .bind(tid)
                .execute(&mut *self.tx)
                .await
                .map_err(db_err)?;
        }
        Ok(())
    }

    /// Full relation replacement for the HTTP edit path (identifiers).
    /// Replaces the book's (scheme, value) set. An empty slice clears all
    /// identifiers. Schemes/values are already validated by the server
    /// (non-empty, capped); empty pairs are skipped here as a safety net.
    pub async fn replace_book_identifiers(
        &mut self,
        book_id: i64,
        pairs: &[(String, String)],
    ) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM identifiers WHERE book_id = ?")
            .bind(book_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        for (scheme, value) in pairs
            .iter()
            .map(|(s, v)| (s.trim(), v.trim()))
            .filter(|(s, v)| !s.is_empty() && !v.is_empty())
        {
            sqlx::query(
                "INSERT OR IGNORE INTO identifiers (book_id, scheme, value) VALUES (?, ?, ?)",
            )
            .bind(book_id)
            .bind(scheme)
            .bind(value)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        }
        Ok(())
    }

    pub async fn link_author(
        &mut self,
        book_id: i64,
        author_id: i64,
        position: i64,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "INSERT OR IGNORE INTO book_authors (book_id, author_id, position) VALUES (?, ?, ?)",
        )
        .bind(book_id)
        .bind(author_id)
        .bind(position)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn link_tag(&mut self, book_id: i64, tag_id: i64) -> Result<(), StorageError> {
        sqlx::query("INSERT OR IGNORE INTO book_tags (book_id, tag_id) VALUES (?, ?)")
            .bind(book_id)
            .bind(tag_id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn insert_identifier(
        &mut self,
        book_id: i64,
        scheme: &str,
        value: &str,
    ) -> Result<(), StorageError> {
        sqlx::query("INSERT OR IGNORE INTO identifiers (book_id, scheme, value) VALUES (?, ?, ?)")
            .bind(book_id)
            .bind(scheme)
            .bind(value)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn upsert_asset(
        &mut self,
        book_id: i64,
        kind: &str,
        variant: &str,
        path: &str,
        source_file_id: Option<i64>,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "INSERT INTO book_assets (book_id, kind, variant, path, source_file_id)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (book_id, kind, variant)
             DO UPDATE SET path = excluded.path, source_file_id = excluded.source_file_id",
        )
        .bind(book_id)
        .bind(kind)
        .bind(variant)
        .bind(path)
        .bind(source_file_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn insert_file(
        &mut self,
        book_id: i64,
        collection_id: i64,
        raw: &str,
        norm: &str,
        format: &str,
        size: i64,
        mtime_ns: i64,
        fingerprint: &str,
        content_hash: Option<&str>,
    ) -> Result<BookFileRow, StorageError> {
        let uuid = new_uuid();
        let id = sqlx::query(
            "INSERT INTO book_files (uuid, book_id, collection_id, rel_path_raw,
                                     rel_path_norm, format, size, mtime_ns,
                                     fingerprint, content_hash)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&uuid)
        .bind(book_id)
        .bind(collection_id)
        .bind(raw)
        .bind(norm)
        .bind(format)
        .bind(size)
        .bind(mtime_ns)
        .bind(fingerprint)
        .bind(content_hash)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?
        .last_insert_rowid();
        self.get_file(id).await
    }

    pub async fn get_file(&mut self, id: i64) -> Result<BookFileRow, StorageError> {
        sqlx::query_as::<_, BookFileRow>("SELECT * FROM book_files WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *self.tx)
            .await
            .map_err(db_err)?
            .ok_or_else(|| StorageError::NotFound(format!("file id {id}")))
    }

    pub async fn touch_file(&mut self, id: i64) -> Result<(), StorageError> {
        sqlx::query("UPDATE book_files SET last_seen_at = datetime('now') WHERE id = ?")
            .bind(id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn refresh_file(
        &mut self,
        id: i64,
        size: i64,
        mtime_ns: i64,
        fingerprint: &str,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "UPDATE book_files SET size = ?, mtime_ns = ?, fingerprint = ?,
                                   status = 'present', missing_since = NULL,
                                   last_seen_at = datetime('now')
             WHERE id = ?",
        )
        .bind(size)
        .bind(mtime_ns)
        .bind(fingerprint)
        .bind(id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn set_file_hash(&mut self, id: i64, hash: &str) -> Result<(), StorageError> {
        sqlx::query("UPDATE book_files SET content_hash = ? WHERE id = ?")
            .bind(hash)
            .bind(id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn update_file_format(&mut self, id: i64, format: &str) -> Result<(), StorageError> {
        sqlx::query("UPDATE book_files SET format = ? WHERE id = ?")
            .bind(format)
            .bind(id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn set_file_present(&mut self, id: i64) -> Result<(), StorageError> {
        sqlx::query(
            "UPDATE book_files SET status = 'present', missing_since = NULL,
                                   last_seen_at = datetime('now')
             WHERE id = ?",
        )
        .bind(id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn update_file_paths(
        &mut self,
        id: i64,
        raw: &str,
        norm: &str,
    ) -> Result<(), StorageError> {
        sqlx::query(
            "UPDATE book_files SET rel_path_raw = ?, rel_path_norm = ?,
                                   status = 'present', missing_since = NULL,
                                   last_seen_at = datetime('now')
             WHERE id = ?",
        )
        .bind(raw)
        .bind(norm)
        .bind(id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn mark_missing(&mut self, ids: &[i64]) -> Result<u64, StorageError> {
        let mut n = 0;
        for id in ids {
            let r = sqlx::query(
                "UPDATE book_files SET status = 'missing', missing_since = datetime('now')
                 WHERE id = ? AND status = 'present'",
            )
            .bind(id)
            .execute(&mut *self.tx)
            .await
            .map_err(db_err)?;
            n += r.rows_affected();
        }
        Ok(n)
    }

    pub async fn find_present_by_hash(
        &mut self,
        collection_id: i64,
        hash: &str,
    ) -> Result<Vec<BookFileRow>, StorageError> {
        sqlx::query_as::<_, BookFileRow>(
            "SELECT * FROM book_files
             WHERE collection_id = ? AND content_hash = ? AND status = 'present'",
        )
        .bind(collection_id)
        .bind(hash)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(db_err)
    }

    // ---- fill-empty (Calibre importer) ----

    pub async fn list_files_by_collection(
        &mut self,
        collection_id: i64,
    ) -> Result<Vec<BookFileRow>, StorageError> {
        sqlx::query_as::<_, BookFileRow>(
            "SELECT * FROM book_files WHERE collection_id = ? ORDER BY rel_path_raw",
        )
        .bind(collection_id)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(db_err)
    }

    pub async fn count_book_authors(&mut self, book_id: i64) -> Result<i64, StorageError> {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM book_authors WHERE book_id = ?")
            .bind(book_id)
            .fetch_one(&mut *self.tx)
            .await
            .map_err(db_err)
    }

    pub async fn count_book_tags(&mut self, book_id: i64) -> Result<i64, StorageError> {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM book_tags WHERE book_id = ?")
            .bind(book_id)
            .fetch_one(&mut *self.tx)
            .await
            .map_err(db_err)
    }

    pub async fn identifier_exists(
        &mut self,
        book_id: i64,
        scheme: &str,
        value: &str,
    ) -> Result<bool, StorageError> {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM identifiers WHERE book_id = ? AND scheme = ? AND value = ?",
        )
        .bind(book_id)
        .bind(scheme)
        .bind(value)
        .fetch_one(&mut *self.tx)
        .await
        .map(|n: i64| n > 0)
        .map_err(db_err)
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

    pub async fn ensure_field_definition(
        &mut self,
        key: &str,
        label: &str,
        field_type: &str,
        multi: bool,
        owner: &str,
        config_json: &str,
    ) -> Result<i64, StorageError> {
        sqlx::query(
            "INSERT OR IGNORE INTO field_definitions (key, label, type, multi, owner, config_json)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(key)
        .bind(label)
        .bind(field_type)
        .bind(multi)
        .bind(owner)
        .bind(config_json)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        sqlx::query_scalar::<_, i64>("SELECT id FROM field_definitions WHERE key = ?")
            .bind(key)
            .fetch_one(&mut *self.tx)
            .await
            .map_err(db_err)
    }

    pub async fn has_field_value(
        &mut self,
        book_id: i64,
        field_id: i64,
    ) -> Result<bool, StorageError> {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM field_values WHERE book_id = ? AND field_id = ?",
        )
        .bind(book_id)
        .bind(field_id)
        .fetch_one(&mut *self.tx)
        .await
        .map(|n: i64| n > 0)
        .map_err(db_err)
    }

    pub async fn insert_field_value(
        &mut self,
        book_id: i64,
        field_id: i64,
        value_json: &str,
    ) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "INSERT OR IGNORE INTO field_values (book_id, field_id, value_json) VALUES (?, ?, ?)",
        )
        .bind(book_id)
        .bind(field_id)
        .bind(value_json)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct OutboxRow {
    pub id: i64,
    pub topic: String,
    pub payload_json: String,
    pub claim: Option<String>,
    pub claimed_until: Option<String>,
    pub attempts: i64,
    pub delivered_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct JobRow {
    pub id: i64,
    pub kind: String,
    pub idempotency_key: String,
    pub payload_json: String,
    pub state: String,
    pub priority: i64,
    pub attempts: i64,
    pub max_attempts: i64,
    pub error: Option<String>,
    pub run_after: String,
    pub lease_until: Option<String>,
    pub worker_claim: Option<String>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
pub struct SearchHit {
    pub book_id: i64,
    pub title: String,
    pub rank: f64,
    pub snippet: String,
}

/// Quote each term so user input can never break FTS5 syntax.
/// Returns None for empty queries (match nothing rather than everything).
pub fn fts_escape(query: &str) -> Option<String> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" AND "))
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct UserRow {
    pub id: i64,
    pub uuid: String,
    pub username: String,
    pub display_name: Option<String>,
    pub password_hash: Option<String>,
    pub role: String,
    pub disabled: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct SessionRow {
    pub id: String,
    pub prefix: Option<String>,
    pub user_id: i64,
    pub expires_at: String,
    pub absolute_expires_at: Option<String>,
    pub user_agent: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
pub struct TokenRow {
    pub id: i64,
    pub user_id: i64,
    pub name: String,
    pub prefix: Option<String>,
    pub token_hash: String,
    pub scopes: String,
    pub last_used_at: Option<String>,
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
pub struct MemberRow {
    pub user_id: i64,
    pub username: String,
    pub level: String,
    pub granted_at: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct FieldDefinitionRow {
    pub id: i64,
    pub key: String,
    pub label: String,
    #[sqlx(rename = "type")]
    pub field_type: String,
    pub multi: bool,
    pub owner: String,
    pub config_json: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct FieldValueRow {
    pub book_id: i64,
    pub field_id: i64,
    pub value_json: String,
    pub field_key: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn test_db() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("test.sqlite")).await.unwrap();
        (dir, db)
    }

    #[tokio::test]
    async fn foreign_keys_are_enforced() {
        let (_dir, db) = test_db().await;
        // book_files references books + collections: both missing -> must fail.
        let err = sqlx::query(
            "INSERT INTO book_files (uuid, book_id, collection_id, rel_path_raw,
                                     rel_path_norm, format, size, mtime_ns, fingerprint)
             VALUES ('x', 999, 999, 'a.epub', 'a.epub', 'epub', 1, 1, 'fp')",
        )
        .execute(db.pool())
        .await
        .unwrap_err();
        assert!(matches!(db_err(err), StorageError::Db(_)));
    }

    #[tokio::test]
    async fn norm_collisions_conflict() {
        let (_dir, db) = test_db().await;
        let c = db
            .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
            .await
            .unwrap();
        let b = db
            .insert_book("T", "t", None, None, None, None, None)
            .await
            .unwrap();
        db.insert_file(b.id, c.id, "a.epub", "n", "epub", 1, 1, "fp", None)
            .await
            .unwrap();
        // Same norm, different raw -> UNIQUE(collection_id, rel_path_norm).
        let err = db
            .insert_file(b.id, c.id, "b.epub", "n", "epub", 1, 1, "fp", None)
            .await
            .unwrap_err();
        assert!(matches!(err, StorageError::Conflict(_)));
    }

    #[tokio::test]
    async fn scan_lock_is_exclusive() {
        let (_dir, db) = test_db().await;
        let c = db
            .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
            .await
            .unwrap();
        let g1 = db.claim_scan(c.id).await.unwrap();
        assert!(matches!(
            db.claim_scan(c.id).await,
            Err(StorageError::Conflict(_))
        ));
        db.release_scan(c.id, "Completed").await.unwrap();
        let g2 = db.claim_scan(c.id).await.unwrap();
        assert_eq!(g2, g1 + 1);
    }

    #[test]
    fn json_blobs_are_validated() {
        assert!(check_json_blob(r#"{"v":1}"#, 64).is_ok());
        assert!(check_json_blob("nope", 64).is_err());
        assert!(check_json_blob(r#"{"v":1}"#, 3).is_err());
    }

    #[tokio::test]
    async fn users_sessions_tokens() {
        let (_d, db) = test_db().await;
        let u = db
            .create_user("alice", Some("Alice"), "phc-hash", "admin")
            .await
            .unwrap();
        assert!(matches!(
            db.create_user("alice", None, "x", "user").await,
            Err(StorageError::Conflict(_)) | Err(StorageError::Db(_))
        ));
        db.create_session("hash1", "abc123", u.id, "2099-01-01", "2099-01-01", None)
            .await
            .unwrap();
        assert!(db.get_session("hash1").await.unwrap().is_some());
        db.create_session("hash-old", "def456", u.id, "2000-01-01", "2099-01-01", None)
            .await
            .unwrap();
        assert!(db.get_session("hash-old").await.unwrap().is_none());
        // Absolute expiry alone also kills the session (fail-closed when NULL
        // is modelled by an explicit past date here).
        db.create_session("hash-abs", "ghi789", u.id, "2099-01-01", "2000-01-01", None)
            .await
            .unwrap();
        assert!(db.get_session("hash-abs").await.unwrap().is_none());
        let t = db
            .create_token(u.id, "opds", "lgl01", "tokhash", "[\"read\"]", None)
            .await
            .unwrap();
        assert!(db.get_token_by_prefix("lgl01").await.unwrap().is_some());
        assert!(db.get_token_by_prefix("nope").await.unwrap().is_none());
        db.revoke_token(t.id).await.unwrap();
        assert!(db.get_token_by_prefix("lgl01").await.unwrap().is_none());
        // Password change and disable revoke sessions.
        db.set_password_hash(u.id, "new-hash").await.unwrap();
        assert!(db.get_session("hash1").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn sharing_grant_revoke() {
        let (_d, db) = test_db().await;
        let c = db
            .create_collection("fam", "/tmp", CollectionMode::Readonly, false, None)
            .await
            .unwrap();
        let u = db.create_user("bob", None, "h", "user").await.unwrap();
        assert!(db.get_access(c.id, u.id).await.unwrap().is_none());
        db.grant_access(c.id, u.id, "read", None).await.unwrap();
        assert_eq!(
            db.get_access(c.id, u.id).await.unwrap().as_deref(),
            Some("read")
        );
        db.grant_access(c.id, u.id, "write", None).await.unwrap();
        assert_eq!(
            db.get_access(c.id, u.id).await.unwrap().as_deref(),
            Some("write")
        );
        let members = db.list_members(c.id).await.unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].username, "bob");
        db.revoke_access(c.id, u.id).await.unwrap();
        assert!(db.get_access(c.id, u.id).await.unwrap().is_none());
        assert!(db.list_members(c.id).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn outbox_claim_ack() {
        let (_d, db) = test_db().await;
        sqlx::query("INSERT INTO outbox (topic, payload_json) VALUES ('t', '{}'), ('t', '{}')")
            .execute(db.pool())
            .await
            .unwrap();
        let got = db.outbox_claim(10, 60, "w1").await.unwrap();
        assert_eq!(got.len(), 2);
        let more = db.outbox_claim(10, 60, "w2").await.unwrap();
        assert!(more.is_empty());
        for row in &got {
            db.outbox_ack(row.id).await.unwrap();
        }
        let again = db.outbox_claim(10, 60, "w3").await.unwrap();
        assert!(again.is_empty());
    }

    #[tokio::test]
    async fn job_lifecycle() {
        let (_d, db) = test_db().await;
        let j1 = db.enqueue_job("scan", "k1", "{}", 0, 3, 0).await.unwrap();
        // Idempotent: same key returns the same job.
        let j1b = db.enqueue_job("scan", "k1", "{}", 0, 3, 0).await.unwrap();
        assert_eq!(j1.id, j1b.id);
        let c = db.claim_job(&["scan"], 60, "w1").await.unwrap();
        assert!(c.is_some());
        assert!(db.claim_job(&["scan"], 60, "w2").await.unwrap().is_none());
        db.complete_job(j1.id).await.unwrap();
        assert_eq!(db.get_job(j1.id).await.unwrap().state, "done");
        // Retryable failure requeues until the budget is spent.
        let j2 = db.enqueue_job("hash", "k2", "{}", 0, 2, 0).await.unwrap();
        let _ = db.claim_job(&["hash"], 60, "w1").await.unwrap().unwrap();
        db.fail_job(j2.id, "boom", true, 0).await.unwrap();
        assert_eq!(db.get_job(j2.id).await.unwrap().state, "queued");
        let _ = db.claim_job(&["hash"], 60, "w1").await.unwrap().unwrap();
        db.fail_job(j2.id, "boom", true, 0).await.unwrap();
        assert_eq!(db.get_job(j2.id).await.unwrap().state, "dead");
        // Crashed worker recovery.
        let j3 = db.enqueue_job("x", "k3", "{}", 0, 3, 0).await.unwrap();
        let _ = db.claim_job(&["x"], 60, "w1").await.unwrap().unwrap();
        sqlx::query("UPDATE jobs SET lease_until = '2000-01-01' WHERE id = ?")
            .bind(j3.id)
            .execute(db.pool())
            .await
            .unwrap();
        assert_eq!(db.recover_crashed().await.unwrap(), 1);
        assert_eq!(db.get_job(j3.id).await.unwrap().state, "queued");
    }

    #[tokio::test]
    async fn fts_search_and_reindex() {
        let (_d, db) = test_db().await;
        let c = db
            .create_collection("fam", "/tmp", CollectionMode::Readonly, false, None)
            .await
            .unwrap();
        let b = db
            .insert_book(
                "Dune Messiah",
                "dune messiah",
                None,
                None,
                None,
                Some("en"),
                Some("desert sequel"),
            )
            .await
            .unwrap();
        let aid = db.ensure_author("Frank Herbert").await.unwrap();
        db.link_author(b.id, aid, 0).await.unwrap();
        db.insert_file(
            b.id,
            c.id,
            "d.epub",
            "d.epub",
            "epub",
            10,
            1,
            "fp",
            Some("h"),
        )
        .await
        .unwrap();
        let hits = db.search_books(&[c.id], "desert", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].book_id, b.id);
        let hits = db.search_books(&[c.id], "herbert", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        // No access -> no results, never everything.
        assert!(db.search_books(&[], "desert", 10).await.unwrap().is_empty());
        assert!(
            db.search_books(&[c.id + 999], "desert", 10)
                .await
                .unwrap()
                .is_empty()
        );
        // Syntax-hostile input cannot break the query.
        let hits = db
            .search_books(&[c.id], "desert\" OR \"1\"=\"1", 10)
            .await
            .unwrap();
        assert!(hits.is_empty());
        // Rebuild from relational truth.
        let n = db.reindex_fts().await.unwrap();
        assert_eq!(n, 1);
        let hits = db.search_books(&[c.id], "messiah", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
    }

    #[tokio::test]
    async fn tx_commit_and_rollback() {
        let (_d, db) = test_db().await;
        let mut tx = db.transaction().await.unwrap();
        let b = tx
            .insert_book("Tx Book", "tx book", None, None, None, None, None)
            .await
            .unwrap();
        tx.outbox_emit("BookCreated", "{}").await.unwrap();
        tx.commit().await.unwrap();
        assert!(db.get_book(b.id).await.is_ok());
        assert_eq!(db.outbox_claim(10, 60, "w").await.unwrap().len(), 1);
        // Uncommitted work vanishes with the transaction.
        let mut tx2 = db.transaction().await.unwrap();
        let b2 = tx2
            .insert_book("Lost Book", "lost book", None, None, None, None, None)
            .await
            .unwrap();
        drop(tx2);
        assert!(matches!(
            db.get_book(b2.id).await,
            Err(StorageError::NotFound(_))
        ));
    }

    #[test]
    fn provenance_helpers_accumulate_and_preserve() {
        let s = provenance_with_merged_from(r#"{"v":1}"#, &["a".to_string()]);
        let s = provenance_with_merged_from(&s, &["b".to_string(), "a".to_string()]);
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["merged_from"], serde_json::json!(["a", "b"]));
        // Merge-into preserves a prior merged_from list.
        let s = provenance_with_merged_into(&s, "survivor");
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["merged_from"], serde_json::json!(["a", "b"]));
        assert_eq!(v["merged_into_uuid"], "survivor");
        // Corrupt priors are replaced, never kept or panicked on.
        let s = provenance_with_merged_from("not json", &["x".to_string()]);
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["merged_from"], serde_json::json!(["x"]));
    }

    #[test]
    fn progress_file_refs_accept_two_spellings_only() {
        assert_eq!(
            progress_file_refs(Some(r#"{"v":1,"file_id":7}"#)),
            (Some(7), None)
        );
        assert_eq!(
            progress_file_refs(Some(r#"{"v":1,"file_uuid":"abc"}"#)),
            (None, Some("abc".to_string()))
        );
        // No ref, wrong types, unparsable, non-object: no move.
        assert_eq!(
            progress_file_refs(Some(r#"{"v":1,"percent":1}"#)),
            (None, None)
        );
        assert_eq!(progress_file_refs(Some(r#"{"file_id":"7"}"#)), (None, None));
        assert_eq!(progress_file_refs(Some("nope")), (None, None));
        assert_eq!(progress_file_refs(Some("[1]")), (None, None));
        assert_eq!(progress_file_refs(None), (None, None));
    }

    #[tokio::test]
    async fn split_book_moves_state_with_the_file() {
        let (_d, db) = test_db().await;
        let c = db
            .create_collection("c", "/tmp", CollectionMode::Readonly, false, None)
            .await
            .unwrap();
        let b = db
            .insert_book("Split Me", "split me", None, None, None, None, None)
            .await
            .unwrap();
        let f1 = db
            .insert_file(b.id, c.id, "a.epub", "a.epub", "epub", 10, 1, "fp1", None)
            .await
            .unwrap();
        let f2 = db
            .insert_file(b.id, c.id, "b.epub", "b.epub", "epub", 10, 1, "fp2", None)
            .await
            .unwrap();
        let u = db.create_user("alice", None, "h", "user").await.unwrap();
        // Alice's progress names f2 (moves), bob's names nothing (stays).
        let bob = db.create_user("bob", None, "h", "user").await.unwrap();
        sqlx::query(
            "INSERT INTO user_book_state (user_id, book_id, rating, progress_json, updated_at)
             VALUES (?, ?, 4, ?, '2026-01-01 00:00:00')",
        )
        .bind(u.id)
        .bind(b.id)
        .bind(serde_json::json!({"v": 1, "file_id": f2.id}).to_string())
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO user_book_state (user_id, book_id, rating, progress_json, updated_at)
             VALUES (?, ?, 2, ?, '2026-01-01 00:00:00')",
        )
        .bind(bob.id)
        .bind(b.id)
        .bind(r#"{"v":1,"percent":1}"#)
        .execute(db.pool())
        .await
        .unwrap();
        let mut tx = db.transaction().await.unwrap();
        let new_id = tx.split_book(b.id, &[f2.id]).await.unwrap();
        tx.commit().await.unwrap();
        assert!(new_id != b.id);
        let moved: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM user_book_state WHERE book_id = ? AND user_id = ?",
        )
        .bind(new_id)
        .bind(u.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(moved, 1, "f2 progress follows f2");
        let stayed: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM user_book_state WHERE book_id = ? AND user_id = ?",
        )
        .bind(b.id)
        .bind(bob.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(stayed, 1, "no-ref progress stays");
        // Re-validate: splitting the last file is InvalidInput.
        let mut tx = db.transaction().await.unwrap();
        assert!(matches!(
            tx.split_book(b.id, &[f1.id]).await,
            Err(StorageError::InvalidInput(_))
        ));
        drop(tx);
        // Migration 0005 backfilled ordinary books.
        assert_eq!(
            db.get_book(b.id).await.unwrap().provenance_json,
            r#"{"v":1}"#
        );
    }
}
