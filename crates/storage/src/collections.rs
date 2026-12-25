//! Collection rows + per-actor visibility (`visible_collections`).
//!
//! Unregister (`delete_collection`, plan §2.1/§14.5): pure SQL, never
//! the filesystem. Owner/admin checks and the 404/403/409 matrix live
//! in the server handler; this module owns only the orphan cascade
//! and the scan-lock guard.

use crate::Db;
use crate::db_err;
use crate::{CollectionRow, StorageError, VisibleCollection, new_uuid};
use lgl_core::CollectionMode;

/// Validate + normalize an s3 bucket name. Trimmed; must be
/// non-empty afterwards with no `/`, `\`, NUL, whitespace, or control
/// characters (a bucket is one object-store name, never a path).
/// Full S3 bucket-naming rules (length, DNS subset) are deliberately
/// NOT enforced: S3-compatible stores differ, and this slice
/// performs no reachability check either way.
pub fn validate_s3_bucket(raw: &str) -> Result<String, StorageError> {
    let bucket = raw.trim().to_string();
    if bucket.is_empty()
        || bucket.contains('/')
        || bucket.contains('\\')
        || bucket.contains('\0')
        || bucket.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(StorageError::InvalidInput(
            "s3 bucket must be a non-empty name without slashes".to_string(),
        ));
    }
    Ok(bucket)
}

/// Validate an s3 key prefix (the collection root inside the
/// bucket) with `lgl_collfs::check_components` semantics: one or
/// more `/`-separated non-empty segments, none `.`/`..`, no leading
/// or trailing slash, no interior NUL. Backslashes are additionally
/// rejected (a `\` is a valid filename char on local filesystems
/// but never valid inside an S3 key segment here, and accepting it
/// would invite separator confusion). The empty string (the bucket
/// root) is rejected in this slice: a collection prefix must name
/// a key prefix, not the whole bucket. The value is stored
/// verbatim (no trimming: surrounding spaces are part of the key).
pub fn validate_s3_prefix(raw: &str) -> Result<String, StorageError> {
    if raw.contains('\\') || lgl_collfs::check_components(raw).is_err() {
        return Err(StorageError::InvalidInput(
            "s3 prefix must be a key prefix without empty, `.` or `..` segments".to_string(),
        ));
    }
    Ok(raw.to_string())
}

/// Validate an optional s3 region: `None` inherits `[s3].region` /
/// `LGL_S3_REGION` at use time (Slices 2+). `Some` must be a
/// non-empty token after trimming with no `/`, `\`, whitespace, or
/// control characters (e.g. `us-east-1`, R2's `auto`).
pub fn validate_s3_region(raw: Option<&str>) -> Result<Option<String>, StorageError> {
    match raw {
        None => Ok(None),
        Some(v) => {
            let region = v.trim().to_string();
            if region.is_empty()
                || region.contains('/')
                || region.contains('\\')
                || region.chars().any(|c| c.is_whitespace() || c.is_control())
            {
                return Err(StorageError::InvalidInput(
                    "s3 region must be a non-empty token".to_string(),
                ));
            }
            Ok(Some(region))
        }
    }
}

/// Validate an optional s3 endpoint URL: `None` means AWS
/// (virtual-hosted style at use time). `Some` must be an
/// `http://`/`https://` URL with a non-empty host and no
/// whitespace, backslash, or NUL. Shape only: the endpoint is
/// never contacted in this slice (no S3 I/O).
pub fn validate_s3_endpoint(raw: Option<&str>) -> Result<Option<String>, StorageError> {
    match raw {
        None => Ok(None),
        Some(v) => {
            let endpoint = v.trim().to_string();
            let rest = endpoint
                .strip_prefix("https://")
                .or_else(|| endpoint.strip_prefix("http://"));
            let valid = match rest {
                Some(host_and_path) => {
                    let host = host_and_path
                        .split(['/', '?', '#', ':'])
                        .next()
                        .unwrap_or("");
                    !host.is_empty()
                }
                None => false,
            };
            if !valid
                || endpoint.contains('\\')
                || endpoint.contains('\0')
                || endpoint
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control())
            {
                return Err(StorageError::InvalidInput(
                    "s3 endpoint must be an http(s) URL with a host".to_string(),
                ));
            }
            Ok(Some(endpoint))
        }
    }
}

impl Db {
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
    /// Register an s3-backed collection (ADR-0004 D3/D4, Slice 1):
    /// backend `s3`, `root_path` NULL, bucket/prefix/region/endpoint
    /// validated per [`validate_s3_bucket`] and friends. No S3 I/O
    /// happens here (no client exists yet): this row is a
    /// registration, not a probe. Duplicate `(bucket, prefix)`
    /// surfaces as [`StorageError::Conflict`] through the partial
    /// unique index, exactly like the existing name/root duplicates.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_s3_collection(
        &self,
        name: &str,
        bucket: &str,
        prefix: &str,
        region: Option<&str>,
        endpoint: Option<&str>,
        mode: CollectionMode,
        follow_symlinks: bool,
        owner: Option<&str>,
    ) -> Result<CollectionRow, StorageError> {
        let bucket = validate_s3_bucket(bucket)?;
        let prefix = validate_s3_prefix(prefix)?;
        let region = validate_s3_region(region)?;
        let endpoint = validate_s3_endpoint(endpoint)?;
        let mode_s = match mode {
            CollectionMode::Readonly => "readonly",
            CollectionMode::Managed => "managed",
        };
        let uuid = new_uuid();
        sqlx::query(
            "INSERT INTO collections
                 (uuid, name, root_path, mode, follow_symlinks, owner_user_id,
                  backend, s3_bucket, s3_prefix, s3_region, s3_endpoint)
             VALUES (?, ?, NULL, ?, ?, ?, 's3', ?, ?, ?, ?)",
        )
        .bind(&uuid)
        .bind(name)
        .bind(mode_s)
        .bind(follow_symlinks)
        .bind(owner)
        .bind(&bucket)
        .bind(&prefix)
        .bind(region)
        .bind(endpoint)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        self.get_collection_by_name(name).await
    }
    /// Whether any s3 collection already claims `(bucket, prefix)`.
    /// Fast-path helper only (the partial unique index is
    /// authoritative under races); callers still map an insert
    /// `Conflict` to 409.
    pub async fn s3_bucket_prefix_in_use(
        &self,
        bucket: &str,
        prefix: &str,
    ) -> Result<bool, StorageError> {
        sqlx::query_scalar::<_, i64>(
            "SELECT EXISTS(SELECT 1 FROM collections
              WHERE backend = 's3' AND s3_bucket = ? AND s3_prefix = ?)",
        )
        .bind(bucket)
        .bind(prefix)
        .fetch_one(&self.pool)
        .await
        .map(|v| v != 0)
        .map_err(db_err)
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
                        c.created_at, c.backend, c.s3_bucket, c.s3_prefix,
                        c.s3_region, c.s3_endpoint,
                        'write' AS level,
                        (SELECT COUNT(DISTINCT bf.book_id)
                           FROM book_files bf
                          WHERE bf.collection_id = c.id AND bf.status = 'present') AS book_count
                 FROM collections c ORDER BY c.name, c.id",
            )
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
        } else {
            sqlx::query_as::<_, VisibleCollection>(
                "SELECT c.id, c.uuid, c.name, c.root_path, c.mode, c.follow_symlinks,
                        c.scan_interval_secs, c.settings_json, c.owner_user_id,
                        c.created_at, c.backend, c.s3_bucket, c.s3_prefix,
                        c.s3_region, c.s3_endpoint,
                        ca.level AS level,
                        (SELECT COUNT(DISTINCT bf.book_id)
                           FROM book_files bf
                          WHERE bf.collection_id = c.id AND bf.status = 'present') AS book_count
                 FROM collections c
                 JOIN collection_access ca ON ca.collection_id = c.id
                 WHERE ca.user_id = ? AND ca.level IN ('read', 'write')
                 ORDER BY c.name, c.id",
            )
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
        }
    }

    /// Whether a scan currently holds this collection's lock
    /// (`scanner_state.locked_until` in the future). Mirrors the
    /// [`Self::claim_scan`] rule (`locked_until IS NULL OR past` is
    /// free): a non-NULL future `locked_until` means an inline scan
    /// transaction is running and the collection must not be
    /// unregistered half-way through it.
    pub async fn scan_in_progress(&self, collection_id: i64) -> Result<bool, StorageError> {
        sqlx::query_scalar::<_, i64>(
            "SELECT EXISTS(SELECT 1 FROM scanner_state \
             WHERE collection_id = ? AND locked_until IS NOT NULL \
             AND locked_until > datetime('now'))",
        )
        .bind(collection_id)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)
        .map(|v| v != 0)
    }

    /// Unregister a collection with the orphan cascade in one
    /// transaction. Unguarded by owner/admin policy (the server
    /// handler enforces 404/403 first); the scan lock is re-checked
    /// inside the transaction, then held for the delete duration via
    /// [`crate::Tx::hold_scan_lock`] (the same `+15 minutes`
    /// `locked_until` rule [`Self::claim_scan`] reads), and reported
    /// as [`StorageError::Conflict`] so a concurrent `claim_scan`
    /// cannot slip between the handler's pre-check and the deletes —
    /// a racing scan aborts with `Conflict` (`LockHeld` in the
    /// scanner) instead of running against rows being deleted.
    /// The `scanner_state` row is deleted with the collection
    /// (`CASCADE`), so nothing needs releasing.
    /// Returns `false` when the collection does not exist.
    ///
    /// What runs here, atomically:
    /// - Orphan books (have at least one `book_files` row in this
    ///   collection and no `book_files` row in any other collection,
    ///   counting every status) are deleted: `DELETE FROM books`
    ///   cascades to their file rows, `book_authors`/`book_tags`/
    ///   `identifiers`/`book_assets`/`field_values`/
    ///   `user_book_state`/`shelf_books`, and the `books_fts`
    ///   trigger drops their FTS rows. Hidden (merged-loser) orphans
    ///   go too — they are already invisible, and the survivor keeps
    ///   the `merged_from` provenance.
    /// - Books with files in other collections stay: only this
    ///   collection's file rows are deleted. An asset whose
    ///   `source_file_id` names a deleted file becomes `NULL`
    ///   (`ON DELETE SET NULL`, the split precedent: unprovenanced
    ///   assets are never served) while its relations, shelves, and
    ///   per-user state are untouched.
    /// - Shelf rows themselves stay: emptied shelves are valid empty
    ///   shelves (only `shelf_books` memberships cascade away).
    /// - `DELETE FROM collections` cascades to `collection_access`
    ///   and `scanner_state` (the ephemeral lock/generation row goes
    ///   with the collection; outbox `scan.started`/completed rows
    ///   and `jobs` rows carry no FK and stay as immutable history).
    ///   `outbox`/`jobs` are deliberately untouched.
    ///
    /// The filesystem is never touched by this method (no FS calls):
    /// files on disk stay byte-identical after unregister, for
    /// managed collections exactly as for readonly ones.
    pub async fn delete_collection(&self, collection_id: i64) -> Result<bool, StorageError> {
        if self.scan_in_progress(collection_id).await? {
            return Err(StorageError::Conflict(
                "collection scan in progress".to_string(),
            ));
        }
        let mut tx = self.transaction().await?;
        let locked: i64 = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM scanner_state \
             WHERE collection_id = ? AND locked_until IS NOT NULL \
             AND locked_until > datetime('now'))",
        )
        .bind(collection_id)
        .fetch_one(&mut *tx.tx)
        .await
        .map_err(db_err)?;
        if locked != 0 {
            return Err(StorageError::Conflict(
                "collection scan in progress".to_string(),
            ));
        }
        let exists: i64 =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM collections WHERE id = ?)")
                .bind(collection_id)
                .fetch_one(&mut *tx.tx)
                .await
                .map_err(db_err)?;
        if exists == 0 {
            return Ok(false);
        }
        // Hold the scan lock for the deletes: the conditional hold
        // fails with `Conflict` if a scan claimed between the
        // re-check above and here, and the future `locked_until`
        // makes any later `claim_scan` abort with `Conflict`
        // (`LockHeld` in the scanner) instead of racing the deletes.
        // The writer lock also serializes the two writers in SQLite.
        // Runs after the existence check so a nonexistent id still
        // returns `Ok(false)` without a bogus `scanner_state` row.
        tx.hold_scan_lock(collection_id).await?;
        sqlx::query(
            "DELETE FROM books WHERE id IN (
               SELECT DISTINCT stock.book_id FROM book_files stock
                WHERE stock.collection_id = ?
                  AND NOT EXISTS (
                    SELECT 1 FROM book_files other
                     WHERE other.book_id = stock.book_id
                       AND other.collection_id != ?))",
        )
        .bind(collection_id)
        .bind(collection_id)
        .execute(&mut *tx.tx)
        .await
        .map_err(db_err)?;
        sqlx::query("DELETE FROM book_files WHERE collection_id = ?")
            .bind(collection_id)
            .execute(&mut *tx.tx)
            .await
            .map_err(db_err)?;
        sqlx::query("DELETE FROM collections WHERE id = ?")
            .bind(collection_id)
            .execute(&mut *tx.tx)
            .await
            .map_err(db_err)?;
        tx.commit().await?;
        Ok(true)
    }
}
