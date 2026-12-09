//! SQLite repositories + embedded migrations.
//!
//! Every connection enforces `foreign_keys=ON`, WAL, and a busy timeout.
//! [`Db::open`] verifies FK enforcement and fails closed if it is off.

use libris_core::{Book, BookFile, Collection, CollectionMode, FileFormat, FileStatus};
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

#[derive(Debug)]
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

/// Validate a JSON blob before it is stored: size-capped, valid JSON.
pub fn check_json_blob(raw: &str, max_bytes: usize) -> Result<(), StorageError> {
    if raw.len() > max_bytes {
        return Err(StorageError::Db("json blob too large".to_string()));
    }
    serde_json::from_str::<serde_json::Value>(raw)
        .map_err(|e| StorageError::Db(format!("invalid json: {e}")))?;
    Ok(())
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
}
