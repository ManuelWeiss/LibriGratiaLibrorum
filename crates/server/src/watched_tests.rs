//! Watched import folder tests.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::test_build::{real_epub_bytes, real_mobi_bytes};
use crate::test_library::seed_library_users;
use crate::test_support::db_app;
use crate::watched::{WatchedConfig, WatchedOutcome, import_watched_file, poll_once};

struct WatchFx {
    _dir: tempfile::TempDir,
    db: lgl_storage::Db,
    watched: PathBuf,
    lib: PathBuf,
    cfg: WatchedConfig,
    coll_id: i64,
}

async fn watch_fixture() -> WatchFx {
    let (dir, db, _app) = db_app(true).await;
    let (alice, _bob, _admin) = seed_library_users(&db).await;
    let data_dir = dir.path().join("data");
    let watched = dir.path().join("watched");
    let lib = dir.path().join("lib");
    for d in [&data_dir, &watched, &lib] {
        std::fs::create_dir_all(d).unwrap();
    }
    let coll = db
        .create_collection(
            "watch-target",
            lib.to_str().unwrap(),
            lgl_core::CollectionMode::Managed,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(coll.id, alice.id, "write", Some("test"))
        .await
        .unwrap();
    let cfg = WatchedConfig {
        watched_dir: watched.clone(),
        data_dir: data_dir.clone(),
        uploads_collection: None,
        delete_on_import: false,
        poll_secs: 60,
        max_upload_bytes: crate::config::default_max_upload_bytes(),
        object_store_factory: crate::worker::test_factory(),
    };
    WatchFx {
        _dir: dir,
        db,
        watched,
        lib,
        cfg,
        coll_id: coll.id,
    }
}

async fn coll_of(fx: &WatchFx) -> lgl_storage::CollectionRow {
    fx.db.get_collection(fx.coll_id).await.unwrap()
}

#[tokio::test]
async fn watched_import_stable_file_once() {
    let fx = watch_fixture().await;
    let _coll = coll_of(&fx).await;
    let src = fx.watched.join("drop.epub");
    std::fs::write(&src, real_epub_bytes("Watched Title", "Watched Author")).unwrap();
    // Two polls: first records stability, second imports.
    let mut pending: HashMap<PathBuf, (u64, i128)> = HashMap::new();
    let mut done: HashMap<PathBuf, (u64, i128)> = HashMap::new();
    poll_once(&fx.db, &fx.cfg, &mut pending, &mut done).await;
    assert!(
        fx.db
            .find_present_by_hash(fx.coll_id, &"0".repeat(64))
            .await
            .unwrap()
            .is_empty()
    );
    // No book yet after one poll (stability window).
    let books: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM books")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(books, 0, "first poll must not import (partial-write guard)");
    poll_once(&fx.db, &fx.cfg, &mut pending, &mut done).await;
    let books: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM books")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(books, 1, "second poll imports the stable file");
    assert!(fx.lib.join("drop.epub").exists(), "dest file copied");
    assert!(src.exists(), "copy, not move: source kept by default");
    // Third poll is a no-op (done record).
    poll_once(&fx.db, &fx.cfg, &mut pending, &mut done).await;
    let files: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_files")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(files, 1);
}

#[tokio::test]
async fn watched_symlink_escape_rejected() {
    let fx = watch_fixture().await;
    let coll = coll_of(&fx).await;
    let outside = fx._dir.path().join("outside.epub");
    std::fs::write(&outside, real_epub_bytes("Outside", "Out Author")).unwrap();
    let link = fx.watched.join("link.epub");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let outcome = import_watched_file(&fx.db, &fx.cfg, &coll, &link).await;
    assert!(
        matches!(outcome, WatchedOutcome::Rejected { .. }),
        "symlink must be rejected: {outcome:?}"
    );
    let books: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM books")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(books, 0, "symlink content must never index");
}

#[tokio::test]
async fn watched_rejects_unknown_and_keeps_source() {
    let fx = watch_fixture().await;
    let coll = coll_of(&fx).await;
    let src = fx.watched.join("notes.txt");
    std::fs::write(&src, b"plain text").unwrap();
    let outcome = import_watched_file(&fx.db, &fx.cfg, &coll, &src).await;
    assert!(matches!(outcome, WatchedOutcome::Rejected { .. }));
    assert!(src.exists(), "rejected sources are never deleted");
    let books: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM books")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(books, 0);
    // MOBI drop also imports (second format parity).
    let mobi_src = fx.watched.join("drop.mobi");
    std::fs::write(&mobi_src, real_mobi_bytes()).unwrap();
    let outcome = import_watched_file(&fx.db, &fx.cfg, &coll, &mobi_src).await;
    assert!(
        matches!(outcome, WatchedOutcome::Imported { .. }),
        "{outcome:?}"
    );
    assert!(fx.lib.join("drop.mobi").exists());
}

#[tokio::test]
async fn watched_delete_on_import_removes_source() {
    let mut fx = watch_fixture().await;
    fx.cfg.delete_on_import = true;
    let coll = coll_of(&fx).await;
    let src = fx.watched.join("drop.epub");
    std::fs::write(&src, real_epub_bytes("Del", "Del Author")).unwrap();
    let outcome = import_watched_file(&fx.db, &fx.cfg, &coll, &src).await;
    assert!(matches!(outcome, WatchedOutcome::Imported { .. }));
    assert!(!src.exists(), "source removed after successful import");
    assert!(fx.lib.join("drop.epub").exists());
}

#[tokio::test]
async fn watched_startup_files_import_once_idempotent_by_hash() {
    let fx = watch_fixture().await;
    // Pre-existing file (at startup) + restart: second import of the
    // same bytes under a new watched name dedupes by hash.
    let first = fx.watched.join("first.epub");
    let bytes = real_epub_bytes("Once", "Once Author");
    std::fs::write(&first, &bytes).unwrap();
    let coll = coll_of(&fx).await;
    let o1 = import_watched_file(&fx.db, &fx.cfg, &coll, &first).await;
    assert!(matches!(o1, WatchedOutcome::Imported { .. }));
    let second = fx.watched.join("second.epub");
    std::fs::write(&second, &bytes).unwrap();
    let o2 = import_watched_file(&fx.db, &fx.cfg, &coll, &second).await;
    match o2 {
        WatchedOutcome::Deduplicated { book_uuid, file_id } => match &o1 {
            WatchedOutcome::Imported {
                book_uuid: b1,
                file_id: f1,
            } => {
                assert_eq!(&book_uuid, b1);
                assert_eq!(file_id, *f1);
            }
            other => panic!("unexpected first: {other:?}"),
        },
        other => panic!("second must dedupe: {other:?}"),
    }
}
