//! Scan lock: claim/release (per-collection, lease-based).
//!
//! Held rule (pinned): a lock is HELD iff
//! `locked_until IS NOT NULL AND locked_until >= datetime('now')`.
//! This is the same rule `claim_scan` uses (free when NULL or
//! `< datetime('now')`): an expired-but-not-released lease reads as
//! NOT held everywhere (`clear_scan_lock`, `get_scan_lock`,
//! `list_scan_locks`, `LockHeld` surfacing).

use crate::Db;
use crate::StorageError;
use crate::Tx;
use crate::db_err;
use sqlx::FromRow;

/// One collection's scan-lock state (admin visibility + force-release).
///
/// `collection` is the collection name (joined from `collections`);
/// `generation` is 0 and the nullable fields are `None` when a
/// collection has no `scanner_state` row yet (list view). `locked_until`
/// is the raw stored string; `lock_held` applies the pinned held rule
/// (computed in SQL so an expired lease reads as not held).
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct ScanLockState {
    pub collection: String,
    pub generation: i64,
    pub locked_until: Option<String>,
    pub lock_held: bool,
    pub last_outcome: Option<String>,
    pub updated_at: Option<String>,
}

impl Db {
    /// Claim the per-collection scan lock. Returns the new generation, or
    /// [`StorageError::Conflict`] when another scan holds it. The
    /// conflict message names the current `locked_until` so a stranded
    /// lock is diagnosable from the error alone.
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
            let locked_until: Option<String> = sqlx::query_scalar(
                "SELECT locked_until FROM scanner_state WHERE collection_id = ?",
            )
            .bind(collection_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .flatten();
            let message = match locked_until {
                Some(until) => format!("scan already in progress (locked until {until})"),
                None => "scan already in progress".to_string(),
            };
            return Err(StorageError::Conflict(message));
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

    /// Break a held scan lock (force-release): sets
    /// `locked_until = NULL`, `last_outcome = 'released-by-admin'`
    /// (touching `updated_at`) where a lock is actually held.
    /// Returns whether a lock was held (`rows_affected > 0`).
    /// Idempotent: with no held lock (no row, released, or an
    /// expired-but-not-released lease) it returns `false`, never
    /// errors, and leaves `last_outcome` untouched for expired rows.
    pub async fn clear_scan_lock(&self, collection_id: i64) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE scanner_state
             SET locked_until = NULL,
                 last_outcome = 'released-by-admin',
                 updated_at = datetime('now')
             WHERE collection_id = ?
               AND locked_until IS NOT NULL
               AND locked_until >= datetime('now')",
        )
        .bind(collection_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() > 0)
    }

    /// Current scan-lock state for one collection, or `None` when it
    /// has no `scanner_state` row yet.
    pub async fn get_scan_lock(
        &self,
        collection_id: i64,
    ) -> Result<Option<ScanLockState>, StorageError> {
        sqlx::query_as::<_, ScanLockState>(
            "SELECT c.name AS collection,
                    s.generation AS generation,
                    s.locked_until AS locked_until,
                    (s.locked_until IS NOT NULL AND s.locked_until >= datetime('now')) AS lock_held,
                    s.last_outcome AS last_outcome,
                    s.updated_at AS updated_at
             FROM scanner_state s
             JOIN collections c ON c.id = s.collection_id
             WHERE s.collection_id = ?",
        )
        .bind(collection_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)
    }

    /// Scan-lock state for EVERY collection (one join, never N+1),
    /// ordered by collection name. Collections with no
    /// `scanner_state` row read as `generation = 0`,
    /// `locked_until = NULL`, `lock_held = false`,
    /// `last_outcome = NULL`, `updated_at = NULL`.
    pub async fn list_scan_locks(&self) -> Result<Vec<ScanLockState>, StorageError> {
        sqlx::query_as::<_, ScanLockState>(
            "SELECT c.name AS collection,
                    COALESCE(s.generation, 0) AS generation,
                    s.locked_until AS locked_until,
                    (s.locked_until IS NOT NULL AND s.locked_until >= datetime('now')) AS lock_held,
                    s.last_outcome AS last_outcome,
                    s.updated_at AS updated_at
             FROM collections c
             LEFT JOIN scanner_state s ON s.collection_id = c.id
             ORDER BY c.name, c.id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }
}

impl<'c> Tx<'c> {
    /// Hold the scan lock for the duration of the caller's
    /// transaction (the delete's writer lock).
    ///
    /// Mirrors [`Db::claim_scan`]'s `locked_until` rule exactly:
    /// `NULL`/past is free, otherwise held; a free row is held with
    /// `datetime('now', '+15 minutes')`. The same INSERT + conditional
    /// UPDATE makes a concurrent `claim_scan` see a future
    /// `locked_until` and return [`StorageError::Conflict`]
    /// (surfaced to scanners as `ScanError::LockHeld`) rather than
    /// running against rows being deleted. `generation` is
    /// deliberately left untouched (a delete is not a scan); the row
    /// is deleted with the collection (`CASCADE`), so there is
    /// nothing to release.
    ///
    /// Returns [`StorageError::Conflict`] if a scan claimed between
    /// the caller's lock check and this hold (conditional UPDATE
    /// affects 0 rows), so the caller aborts with zero writes.
    pub(crate) async fn hold_scan_lock(&mut self, collection_id: i64) -> Result<(), StorageError> {
        sqlx::query(
            "INSERT INTO scanner_state (collection_id, generation, locked_until, updated_at)
             VALUES (?, 0, NULL, datetime('now'))
             ON CONFLICT (collection_id) DO NOTHING",
        )
        .bind(collection_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        let r = sqlx::query(
            "UPDATE scanner_state
             SET locked_until = datetime('now', '+15 minutes'),
                 updated_at = datetime('now')
             WHERE collection_id = ?
               AND (locked_until IS NULL OR locked_until < datetime('now'))",
        )
        .bind(collection_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_err)?;
        if r.rows_affected() == 0 {
            return Err(StorageError::Conflict(
                "collection scan in progress".to_string(),
            ));
        }
        Ok(())
    }
}
