use crate::*;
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
    db.enqueue_job("scan", "k1", "{}", 0, 3, 0, None)
        .await
        .unwrap();
    db.enqueue_job("scan", "k2", "{}", 0, 3, 0, None)
        .await
        .unwrap();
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
    db.enqueue_job("hash", "k1", "{}", 0, 3, 0, None)
        .await
        .unwrap();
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
    db.enqueue_job("hash", "k1", "{}", 0, 3, 0, None)
        .await
        .unwrap();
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
