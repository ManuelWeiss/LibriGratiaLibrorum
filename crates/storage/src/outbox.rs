//! Transactional outbox: claim, ack, read-only poll.

use crate::Db;
use crate::db_err;
use crate::{OutboxRow, StorageError};

impl Db {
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
}
