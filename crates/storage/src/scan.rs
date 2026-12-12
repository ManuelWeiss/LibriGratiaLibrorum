//! Scan lock: claim/release (per-collection, lease-based).

use crate::Db;
use crate::StorageError;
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
