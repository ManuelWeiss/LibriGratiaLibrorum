//! Job queue types (Phase 2 owns persistence). Phase 0: states and idempotency.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
    Dead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    ScanCollection,
    ExtractFile,
    HashFile,
    MakeThumbnails,
    Reindex,
    FetchMetadata,
    PurgeMissing,
    MoveFiles,
}

/// Idempotency key: unique per (kind, target). Retries reuse it; double
/// execution is prevented by the lease claim in Phase 2.
pub fn idempotency_key(kind: JobKind, target: &str) -> String {
    format!(
        "{}:{target}",
        serde_json::to_string(&kind).unwrap().trim_matches('"')
    )
}

// ---- worker (Phase 2) ----

use libris_storage::{Db, JobRow, StorageError};
use std::sync::Arc;
use tokio::sync::Notify;

#[derive(Debug, thiserror::Error)]
pub enum JobsError {
    #[error("storage: {0}")]
    Storage(#[from] StorageError),
    #[error("handler panicked or was cancelled")]
    HandlerFailed,
}

/// What a handler decides after processing a job.
#[derive(Debug, Clone)]
pub enum JobOutcome {
    Done,
    /// Ask for requeue with a custom backoff. The message is stored as the
    /// job error for observability.
    Retry {
        backoff_secs: i64,
        message: String,
    },
}

/// A handler failure. `retryable` selects requeue-with-backoff vs dead-letter.
#[derive(Debug, Clone)]
pub struct HandlerError {
    pub retryable: bool,
    pub message: String,
}

impl HandlerError {
    pub fn retry(message: impl Into<String>) -> Self {
        Self {
            retryable: true,
            message: message.into(),
        }
    }

    pub fn permanent(message: impl Into<String>) -> Self {
        Self {
            retryable: false,
            message: message.into(),
        }
    }
}

/// Domain work plugged into the worker. Implementations must be idempotent:
/// a crash between handling and `complete_job` requeues the job after the
/// lease expires.
///
/// Native `async fn` is deliberate: all handlers live in this workspace and
/// their futures are `Send` (DB-backed). The lint is suppressed with that
/// justification rather than pulling in `async-trait`.
#[allow(async_fn_in_trait)]
pub trait JobHandler: Send + Sync {
    async fn handle(&self, job: &JobRow) -> Result<JobOutcome, HandlerError>;
}

/// Lease-based worker: claims one due job, heartbeats while the handler
/// runs, then completes or fails it. `run_until_idle` is what the CLI and
/// the future server worker loop build on.
pub struct Worker<H> {
    db: Db,
    kinds: Vec<String>,
    claim: String,
    lease_secs: i64,
    handler: H,
}

impl<H> std::fmt::Debug for Worker<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Worker")
            .field("kinds", &self.kinds)
            .field("claim", &self.claim)
            .field("lease_secs", &self.lease_secs)
            .finish_non_exhaustive()
    }
}

impl<H: JobHandler> Worker<H> {
    pub fn new(db: Db, kinds: Vec<String>, lease_secs: i64, handler: H) -> Self {
        let claim = format!(
            "worker-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        Self {
            db,
            kinds,
            claim,
            lease_secs,
            handler,
        }
    }

    /// Claim and process a single job. Returns true when one was processed.
    pub async fn run_once(&self) -> Result<bool, JobsError> {
        let kind_refs: Vec<&str> = self.kinds.iter().map(String::as_str).collect();
        let Some(job) = self
            .db
            .claim_job(&kind_refs, self.lease_secs, &self.claim)
            .await?
        else {
            return Ok(false);
        };
        // Heartbeat keeps the lease alive for long handlers; a dead worker
        // simply stops heartbeating and `recover_crashed` requeues.
        // The Notify wakes the sleeper the moment handling finishes.
        let awake = Arc::new(Notify::new());
        let hb_awake = awake.clone();
        let hb_db = self.db.clone();
        let hb_id = job.id;
        let hb_lease = self.lease_secs;
        let hb_interval = (self.lease_secs.max(3) / 3) as u64;
        let hb = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = hb_awake.notified() => break,
                    () = tokio::time::sleep(std::time::Duration::from_secs(hb_interval)) => {
                        if hb_db.heartbeat_job(hb_id, hb_lease).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let result = self.handler.handle(&job).await;
        awake.notify_one();
        hb.await.ok();
        match result {
            Ok(JobOutcome::Done) => self.db.complete_job(job.id).await?,
            Ok(JobOutcome::Retry {
                backoff_secs,
                message,
            }) => {
                self.db
                    .fail_job(job.id, &message, true, backoff_secs)
                    .await?;
            }
            Err(e) => {
                let backoff = (30_i64.saturating_mul(1 << job.attempts.min(6))).min(3600);
                self.db
                    .fail_job(job.id, &e.message, e.retryable, backoff)
                    .await?;
            }
        }
        Ok(true)
    }

    /// Process jobs until none are claimable. Returns the count processed.
    pub async fn run_until_idle(&self) -> Result<usize, JobsError> {
        let mut n = 0;
        while self.run_once().await? {
            n += 1;
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct DoneHandler {
        calls: AtomicUsize,
    }

    impl JobHandler for DoneHandler {
        async fn handle(&self, _job: &JobRow) -> Result<JobOutcome, HandlerError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok(JobOutcome::Done)
        }
    }

    struct FailOnceHandler {
        calls: AtomicUsize,
    }

    impl JobHandler for FailOnceHandler {
        async fn handle(&self, _job: &JobRow) -> Result<JobOutcome, HandlerError> {
            let n = self.calls.fetch_add(1, Ordering::Relaxed);
            if n == 0 {
                // Zero backoff so the test reclaims immediately; production
                // code uses Err(retryable) with exponential backoff instead.
                Ok(JobOutcome::Retry {
                    backoff_secs: 0,
                    message: "boom".to_string(),
                })
            } else {
                Ok(JobOutcome::Done)
            }
        }
    }

    struct DeadHandler;

    impl JobHandler for DeadHandler {
        async fn handle(&self, _job: &JobRow) -> Result<JobOutcome, HandlerError> {
            Err(HandlerError::permanent("bad file"))
        }
    }

    async fn test_db() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("t.db")).await.unwrap();
        (dir, db)
    }

    #[tokio::test]
    async fn worker_drains_queue() {
        let (_d, db) = test_db().await;
        db.enqueue_job("scan", "k1", "{}", 0, 3, 0).await.unwrap();
        db.enqueue_job("scan", "k2", "{}", 0, 3, 0).await.unwrap();
        let w = Worker::new(
            db.clone(),
            vec!["scan".to_string()],
            60,
            DoneHandler {
                calls: AtomicUsize::new(0),
            },
        );
        assert_eq!(w.run_until_idle().await.unwrap(), 2);
        assert!(!w.run_once().await.unwrap());
        assert_eq!(w.handler.calls.load(Ordering::Relaxed), 2);
        assert_eq!(db.list_jobs(Some("done"), 10).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn retryable_failure_requeues_then_completes() {
        let (_d, db) = test_db().await;
        db.enqueue_job("hash", "k1", "{}", 0, 3, 0).await.unwrap();
        let w = Worker::new(
            db.clone(),
            vec!["hash".to_string()],
            60,
            FailOnceHandler {
                calls: AtomicUsize::new(0),
            },
        );
        assert!(w.run_once().await.unwrap());
        let j = db.get_job(1).await.unwrap();
        assert_eq!((j.state.as_str(), j.attempts), ("queued", 1));
        assert!(w.run_once().await.unwrap());
        assert_eq!(db.get_job(1).await.unwrap().state, "done");
    }

    #[tokio::test]
    async fn permanent_failure_goes_dead() {
        let (_d, db) = test_db().await;
        db.enqueue_job("hash", "k1", "{}", 0, 3, 0).await.unwrap();
        let w = Worker::new(db.clone(), vec!["hash".to_string()], 60, DeadHandler);
        assert!(w.run_once().await.unwrap());
        assert_eq!(db.get_job(1).await.unwrap().state, "dead");
        assert!(!w.run_once().await.unwrap());
    }
    #[test]
    fn idempotency_key_stable() {
        assert_eq!(
            idempotency_key(JobKind::ScanCollection, "c1"),
            "scan_collection:c1"
        );
    }
}
