//! Server worker handler tests (no background loop: the loop is
//! spawned only from `main`, so tests drive `Worker` directly).

use std::time::{Duration, Instant};

use lgl_jobs::{JobHandler, Worker};

use crate::worker::{ServerHandler, prune_due};

async fn handler() -> (tempfile::TempDir, lgl_storage::Db, ServerHandler) {
    let dir = tempfile::tempdir().unwrap();
    let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let handler = ServerHandler {
        db: db.clone(),
        data_dir: dir.path().to_path_buf(),
        embedder: None,
        object_store_factory: crate::worker::test_factory(),
    };
    (dir, db, handler)
}

#[tokio::test]
async fn reindex_job_completes_via_worker() {
    let (_dir, db, handler) = handler().await;
    db.enqueue_job("reindex", "reindex:main", "{}", 0, 3, 0, None)
        .await
        .unwrap();
    let worker = Worker::new(db.clone(), vec!["reindex".to_string()], 60, handler);
    assert_eq!(worker.run_until_idle().await.unwrap(), 1);
    assert_eq!(db.get_job(1).await.unwrap().state, "done");
}

#[tokio::test]
async fn unsupported_kind_is_permanent() {
    let (_dir, db, handler) = handler().await;
    let job = db
        .enqueue_job("hash_file", "hash_file:x", "{}", 0, 3, 0, None)
        .await
        .unwrap();
    let err = handler.handle(&job).await.unwrap_err();
    assert!(!err.retryable);
    assert!(err.message.contains("unsupported kind"));
}

#[tokio::test]
async fn scan_job_without_collection_is_permanent() {
    let (_dir, db, handler) = handler().await;
    let job = db
        .enqueue_job("scan_collection", "scan_collection:x", "{}", 0, 3, 0, None)
        .await
        .unwrap();
    let err = handler.handle(&job).await.unwrap_err();
    assert!(!err.retryable);
    assert_eq!(err.message, "missing collection");
}

#[test]
fn prune_due_first_run_and_hourly_throttle() {
    let now = Instant::now();
    assert!(prune_due(None, now));
    assert!(!prune_due(Some(now), now));
    assert!(!prune_due(Some(now), now + Duration::from_secs(3599)));
    assert!(prune_due(Some(now), now + Duration::from_secs(3600)));
    assert!(prune_due(Some(now), now + Duration::from_secs(7200)));
}
