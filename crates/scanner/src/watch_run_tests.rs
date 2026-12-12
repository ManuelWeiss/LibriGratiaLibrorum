use super::*;
use crate::ScanOutcome;
use crate::watch::watch_tests::{payload_generation, sample_epub, setup};
use std::time::Duration;

#[tokio::test]
async fn handle_stable_batch_bumps_generation() {
    let (_dir, db, root, cache, _id) = setup().await;
    std::fs::write(root.join("a.epub"), sample_epub("A")).unwrap();
    let first = handle_stable_batch(&db, "main", &cache).await.unwrap();
    assert_eq!(first.outcome, ScanOutcome::Completed);
    assert!(first.generation >= 1);
    assert!(first.added >= 1, "first scan should ingest a.epub");
    std::fs::write(root.join("b.epub"), sample_epub("B")).unwrap();
    let second = handle_stable_batch(&db, "main", &cache).await.unwrap();
    assert_eq!(second.outcome, ScanOutcome::Completed);
    assert!(
        second.generation > first.generation,
        "generation must bump: {} -> {}",
        first.generation,
        second.generation
    );
    assert!(second.added >= 1, "second scan should ingest b.epub");
}

#[tokio::test]
async fn handle_stable_batch_rejects_unknown_collection() {
    let (_dir, db, _root, cache, _id) = setup().await;
    assert!(handle_stable_batch(&db, "ghost", &cache).await.is_err());
}

/// One live round-trip: run() must pick up a file created after it
/// started (generation has to increase) and then exit on shutdown.
/// Polls instead of sleeping fixed amounts. If notify is unavailable
/// in some sandboxes the poll times out and this test fails loudly;
/// the coverage must be kept (see report).
#[tokio::test]
async fn watcher_scans_created_file_and_shuts_down() {
    let (_dir, db, root, cache, coll_id) = setup().await;
    let base = handle_stable_batch(&db, "main", &cache).await.unwrap();
    assert_eq!(base.outcome, ScanOutcome::Completed);
    let gen0 = base.generation;

    let (tx, rx) = tokio::sync::watch::channel(false);
    let opts = WatchOptions {
        settle_secs: 1,
        rescan_every_hours: None,
        cache_dir: cache.clone(),
    };
    let handle = tokio::spawn(Watcher::run(db.clone(), "main".to_string(), opts, rx));

    let file = root.join("new.epub");
    let bytes = sample_epub("New");
    std::fs::write(&file, &bytes).unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut last_write = tokio::time::Instant::now();
    let mut max_gen = gen0;
    loop {
        let events = db.outbox_claim(100, 60, "watch-test").await.unwrap();
        for e in &events {
            if e.topic == "scan.finished"
                && let Some(g) = payload_generation(&e.payload_json)
            {
                max_gen = max_gen.max(g);
            }
            db.outbox_ack(e.id).await.unwrap();
        }
        if max_gen > gen0 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "watcher did not rescan within 20s (gen0={gen0}, max={max_gen})"
        );
        // The first write may have raced ahead of the watch registration
        // inside run(); rewrite every few seconds to force a fresh
        // event. Detection is by polling, the rewrite is only the
        // retry cadence.
        if tokio::time::Instant::now() >= last_write + Duration::from_secs(2) {
            std::fs::write(&file, &bytes).unwrap();
            last_write = tokio::time::Instant::now();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // The triggering scan must have actually ingested the new file.
    let files = db.list_files_by_collection(coll_id).await.unwrap();
    assert!(
        files
            .iter()
            .any(|f| f.rel_path_raw == "new.epub" && f.status == "present"),
        "new.epub should be a present file after the watcher scan"
    );

    tx.send(true).unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("watcher did not exit after shutdown")
        .expect("watcher task panicked");
    assert!(outcome.is_ok(), "watcher returned an error: {outcome:?}");
}

#[tokio::test]
async fn watcher_exits_immediately_when_already_shutdown() {
    let (_dir, db, _root, _cache, _id) = setup().await;
    let (tx, rx) = tokio::sync::watch::channel(true);
    drop(tx);
    // A flipped shutdown must short-circuit before any wait; a timeout
    // here means run() is not honouring the initial value.
    let done = tokio::time::timeout(
        Duration::from_secs(5),
        Watcher::run(db, "main".to_string(), WatchOptions::default(), rx),
    )
    .await
    .expect("run hung on an already-shutdown watch channel");
    assert!(done.is_ok(), "run returned an error: {done:?}");
}
