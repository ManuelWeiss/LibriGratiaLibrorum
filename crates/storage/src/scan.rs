//! Scan lock: claim/release (per-collection, lease-based).

use crate::Db;
use crate::StorageError;
use crate::Tx;
use crate::db_err;

impl Db {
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
