//! Job queue: enqueue, lease claim, heartbeat, complete/fail/cancel, recovery.

use crate::Db;
use crate::db_err;
use crate::{JobRow, StorageError};

impl Db {
    /// Enqueue one job, idempotently by `idempotency_key`.
    ///
    /// `initiator_user_id` is the HTTP caller who enqueued the job
    /// (`Some`) or NULL for CLI/system/watcher jobs (`None`, an
    /// admin-only row). On a conflict the existing row is returned
    /// unchanged — in particular its initiator is NEVER overwritten
    /// by a later caller, so a stranger cannot steal visibility of
    /// another user's job by re-enqueueing the same key.
    // 8 args: the 6 enqueue fields + initiator are one call shape
    // at every site; a params struct would churn every caller/test
    // for no safety gain (same precedent as `books.rs`).
    #[allow(clippy::too_many_arguments)]
    pub async fn enqueue_job(
        &self,
        kind: &str,
        idempotency_key: &str,
        payload_json: &str,
        priority: i64,
        max_attempts: i64,
        delay_secs: i64,
        initiator_user_id: Option<i64>,
    ) -> Result<JobRow, StorageError> {
        sqlx::query(
            "INSERT INTO jobs (kind, idempotency_key, payload_json, priority, max_attempts, run_after, initiator_user_id)
             VALUES (?, ?, ?, ?, ?, datetime('now', '+' || ? || ' seconds'), ?)
             ON CONFLICT (idempotency_key) DO NOTHING",
        )
        .bind(kind)
        .bind(idempotency_key)
        .bind(payload_json)
        .bind(priority)
        .bind(max_attempts)
        .bind(delay_secs)
        .bind(initiator_user_id)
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
    /// Newest-first listing for admin visibility: `id` is monotonic with
    /// creation, so `ORDER BY id DESC` puts the most recently enqueued
    /// jobs first regardless of priority (unlike `list_jobs`, which is
    /// priority-first for claiming). The limit is applied in SQL, so
    /// callers get the newest window instead of paging a
    /// priority-ordered window and re-sorting it in the handler.
    pub async fn list_jobs_newest(
        &self,
        limit: i64,
        initiator: Option<i64>,
    ) -> Result<Vec<JobRow>, StorageError> {
        // `None` = admin (all rows, including NULL-initiator);
        // `Some(uid)` = only that initiator's rows (never NULL rows).
        match initiator {
            Some(uid) => sqlx::query_as::<_, JobRow>(
                "SELECT * FROM jobs WHERE initiator_user_id = ? ORDER BY id DESC LIMIT ?",
            )
            .bind(uid)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err),
            None => sqlx::query_as::<_, JobRow>("SELECT * FROM jobs ORDER BY id DESC LIMIT ?")
                .bind(limit)
                .fetch_all(&self.pool)
                .await
                .map_err(db_err),
        }
    }
}
