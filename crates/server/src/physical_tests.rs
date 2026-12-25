//! Physical move + copy tests (plan §2.2).
//!
//! The fixture (`test_library::physical_fixture`) has disjoint
//! managed collections with real bytes on disk, so the job does
//! real copies through `SecureCollectionFs`. Assertions cover the
//! hash-verify + delete-ordering rule (source bytes gone only after
//! a verified commit), the two resurrection behaviors (source scan
//! after a physical move re-adds nothing; rescan after a copy
//! duplicates nothing), placement 422s, and a mid-job failure
//! (unwritable destination → failed job, source untouched).

use axum::http::StatusCode;

use crate::test_build::post_json_value;
use crate::test_extra::outbox_count;
use crate::test_library::physical_fixture;
use crate::worker::ServerHandler;
use lgl_jobs::Worker;

async fn run_move_job(db: &lgl_storage::Db, data_dir: &std::path::Path) {
    let handler = ServerHandler {
        db: db.clone(),
        data_dir: data_dir.to_path_buf(),
        embedder: None,
        object_store_factory: crate::worker::test_factory(),
    };
    let worker = Worker::new(db.clone(), vec!["move_files".to_string()], 60, handler);
    worker.run_until_idle().await.unwrap();
}

async fn move_202(
    fx: &crate::test_library::PhysicalFixture,
    mode: &str,
    dest: &str,
    books: &[String],
) -> serde_json::Value {
    let body = serde_json::json!({"book_uuids": books, "dest_collection": dest, "mode": mode});
    let (s, v) = post_json_value(
        fx.app.clone(),
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        &body,
    )
    .await;
    assert_eq!(s, StatusCode::ACCEPTED, "move request: {v}");
    v
}

async fn file_row(db: &lgl_storage::Db, file_id: i64) -> lgl_storage::BookFileRow {
    sqlx::query_as::<_, lgl_storage::BookFileRow>("SELECT * FROM book_files WHERE id = ?")
        .bind(file_id)
        .fetch_one(db.pool())
        .await
        .unwrap()
}

async fn scan(
    db: &lgl_storage::Db,
    name: &str,
    cache: &std::path::Path,
) -> lgl_scanner::ScanReport {
    let opts = lgl_scanner::ScanOptions {
        deep: false,
        cache_dir: cache.to_path_buf(),
        ..Default::default()
    };
    lgl_scanner::scan_collection(db, name, &opts).await.unwrap()
}

#[tokio::test]
async fn physical_moves_bytes_and_rehomes_row() {
    let fx = physical_fixture().await;
    let dir = fx._dir.path().to_path_buf();
    let v = move_202(
        &fx,
        "physical",
        "dst-phys",
        std::slice::from_ref(&fx.mover_uuid),
    )
    .await;
    let job_id = v["job_id"].as_i64().unwrap();
    run_move_job(&fx.db, &dir).await;
    assert_eq!(fx.db.get_job(job_id).await.unwrap().state, "done");
    // Bytes: gone at source, hash-identical at dest.
    assert!(
        !fx.src_root.join("sub/mover.epub").exists(),
        "source deleted"
    );
    let at_dest = std::fs::read(fx.dst_root.join("sub/mover.epub")).unwrap();
    assert_eq!(blake3::hash(&at_dest).to_hex().to_string(), fx.mover_hash);
    // Row: same identity, re-homed, marker stamped.
    let row = file_row(&fx.db, fx.mover_file_id).await;
    assert_eq!(row.collection_id, fx.dst_coll_id);
    assert_eq!(row.book_id, fx.mover_book_id, "book identity survives");
    assert_eq!(row.rel_path_raw, "sub/mover.epub");
    assert_eq!(row.status, "present");
    let marker = row
        .transferred_from_json
        .expect("physical stamps the marker");
    let v: serde_json::Value = serde_json::from_str(&marker).unwrap();
    assert_eq!(v["transferred_from"][0]["collection_id"], fx.src_coll_id);
    assert_eq!(outbox_count(&fx.db, "file.moved").await, 1);
    // Source scan cannot resurrect it (bytes gone, no source row).
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM books")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let rep = scan(&fx.db, "src-phys", &dir.join("cache")).await;
    assert!(
        matches!(
            rep.outcome,
            lgl_scanner::ScanOutcome::Completed | lgl_scanner::ScanOutcome::CompletedWithWarnings
        ),
        "fake epub bytes warn on refresh but scan completes"
    );
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM books")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(before, after, "no resurrection after physical move");
    // Destination scan finds the row at its path; no duplicate.
    let rep = scan(&fx.db, "dst-phys", &dir.join("cache")).await;
    assert!(
        matches!(
            rep.outcome,
            lgl_scanner::ScanOutcome::Completed | lgl_scanner::ScanOutcome::CompletedWithWarnings
        ),
        "fake epub bytes warn on refresh but scan completes"
    );
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_files WHERE collection_id = ?")
        .bind(fx.dst_coll_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(rows, 3, "dst rows: twin + alias twin + moved, no duplicate");
}

#[tokio::test]
async fn physical_joins_dest_book_on_exact_hash() {
    let fx = physical_fixture().await;
    let dir = fx._dir.path().to_path_buf();
    move_202(
        &fx,
        "physical",
        "dst-phys",
        std::slice::from_ref(&fx.joiner_uuid),
    )
    .await;
    run_move_job(&fx.db, &dir).await;
    assert!(!fx.src_root.join("joiner.epub").exists(), "source deleted");
    assert!(
        fx.dst_root.join("joiner.epub").exists(),
        "bytes at dest path"
    );
    let twin_id: i64 = sqlx::query_scalar("SELECT id FROM books WHERE uuid = ?")
        .bind(&fx.dst_twin_uuid)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let files: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, rel_path_raw FROM book_files WHERE book_id = ? ORDER BY rel_path_raw",
    )
    .bind(twin_id)
    .fetch_all(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(files.len(), 2);
    assert!(files.iter().any(|(_, r)| r == "joiner.epub"));
    // The joiner book now holds zero files (books are never deleted).
    let source_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM book_files bf JOIN books b ON b.id = bf.book_id WHERE b.uuid = ?",
    )
    .bind(&fx.joiner_uuid)
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(source_rows, 0);
}

#[tokio::test]
async fn physical_collapses_onto_existing_alias() {
    let fx = physical_fixture().await;
    let dir = fx._dir.path().to_path_buf();
    move_202(
        &fx,
        "physical",
        "dst-phys",
        std::slice::from_ref(&fx.alias_uuid),
    )
    .await;
    run_move_job(&fx.db, &dir).await;
    // Bytes were already fronted at dest: source row collapsed, bytes gone.
    assert!(!fx.src_root.join("alias.epub").exists());
    assert!(fx.dst_root.join("alias.epub").exists());
    let alias_book_files: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM book_files bf JOIN books b ON b.id = bf.book_id WHERE b.uuid = ?",
    )
    .bind(&fx.alias_twin_uuid)
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(alias_book_files, 1, "alias already fronted the bytes");
    let source_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM book_files bf JOIN books b ON b.id = bf.book_id WHERE b.uuid = ?",
    )
    .bind(&fx.alias_uuid)
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(source_rows, 0);
}

#[tokio::test]
async fn copy_keeps_source_and_adds_dest_row() {
    let fx = physical_fixture().await;
    let dir = fx._dir.path().to_path_buf();
    move_202(
        &fx,
        "copy",
        "dst-phys",
        std::slice::from_ref(&fx.mover_uuid),
    )
    .await;
    run_move_job(&fx.db, &dir).await;
    // Bytes in both roots, hash-identical.
    let src_bytes = std::fs::read(fx.src_root.join("sub/mover.epub")).unwrap();
    let dst_bytes = std::fs::read(fx.dst_root.join("sub/mover.epub")).unwrap();
    assert_eq!(src_bytes, fx.mover_bytes);
    assert_eq!(dst_bytes, fx.mover_bytes);
    // Source row untouched.
    let row = file_row(&fx.db, fx.mover_file_id).await;
    assert_eq!(row.collection_id, fx.src_coll_id);
    assert_eq!(row.status, "present");
    // One new dest row, same book (no twin), single book per side.
    let dst_rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT id, book_id FROM book_files WHERE collection_id = ? AND rel_path_raw = 'sub/mover.epub'",
    )
    .bind(fx.dst_coll_id)
    .fetch_all(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(dst_rows.len(), 1);
    assert_eq!(dst_rows[0].1, fx.mover_book_id);
    assert_eq!(outbox_count(&fx.db, "file.added").await, 1);
    // Rescans on both sides create no duplicates.
    let cache = dir.join("cache");
    scan(&fx.db, "src-phys", &cache).await;
    scan(&fx.db, "dst-phys", &cache).await;
    let files: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_files")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(files, 7, "5 base rows + moved dest row + copied row");
    let books: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM books")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(books, 6, "no new books from rescans");
}

#[tokio::test]
async fn copy_joins_dest_book_on_exact_hash() {
    let fx = physical_fixture().await;
    let dir = fx._dir.path().to_path_buf();
    move_202(
        &fx,
        "copy",
        "dst-phys",
        std::slice::from_ref(&fx.joiner_uuid),
    )
    .await;
    run_move_job(&fx.db, &dir).await;
    assert!(fx.src_root.join("joiner.epub").exists(), "source kept");
    assert!(fx.dst_root.join("joiner.epub").exists(), "copied");
    let twin_id: i64 = sqlx::query_scalar("SELECT id FROM books WHERE uuid = ?")
        .bind(&fx.dst_twin_uuid)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let files: Vec<String> = sqlx::query_scalar(
        "SELECT rel_path_raw FROM book_files WHERE book_id = ? ORDER BY rel_path_raw",
    )
    .bind(twin_id)
    .fetch_all(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(
        files,
        vec!["joiner.epub".to_string(), "twin.epub".to_string()]
    );
    // Source book still holds its own file.
    let source_files: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM book_files bf JOIN books b ON b.id = bf.book_id WHERE b.uuid = ?",
    )
    .bind(&fx.joiner_uuid)
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(source_files, 1);
}

#[tokio::test]
async fn copy_from_readonly_source_ok() {
    let fx = physical_fixture().await;
    let dir = fx._dir.path().to_path_buf();
    move_202(&fx, "copy", "dst-phys", std::slice::from_ref(&fx.ro_uuid)).await;
    run_move_job(&fx.db, &dir).await;
    // ro file is the mover's file (shared root); the copy lands at dst,
    // joining mover's book on exact hash.
    assert!(fx.dst_root.join("sub/mover.epub").exists());
}

#[tokio::test]
async fn physical_from_readonly_and_copy_to_readonly_are_422() {
    let fx = physical_fixture().await;
    // Physical out of a readonly source: generic 422, nothing enqueued.
    let body = serde_json::json!({"book_uuids": [fx.ro_uuid], "dest_collection": "dst-phys", "mode": "physical"});
    let (s, v) = post_json_value(
        fx.app.clone(),
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        &body,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["title"], "not_editable");
    // Copy into a readonly destination: generic 422, nothing enqueued.
    let body = serde_json::json!({"book_uuids": [fx.mover_uuid], "dest_collection": "ro-dst", "mode": "copy"});
    let (s, v) = post_json_value(
        fx.app.clone(),
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        &body,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["title"], "not_editable");
    let jobs = fx.db.list_jobs_newest(10, None).await.unwrap();
    assert!(
        jobs.iter().all(|j| j.kind != "move_files"),
        "zero enqueues: {jobs:?}"
    );
    // A readonly source is never physically modified (bytes + rows intact).
    assert!(fx.src_root.join("sub/mover.epub").exists());
}

#[tokio::test]
async fn unwritable_dest_fails_job_source_untouched() {
    let fx = physical_fixture().await;
    let dir = fx._dir.path().to_path_buf();
    let v = move_202(
        &fx,
        "physical",
        "dst-phys",
        std::slice::from_ref(&fx.mover_uuid),
    )
    .await;
    let job_id = v["job_id"].as_i64().unwrap();
    // Make the destination root unwritable before the job runs: the
    // request already passed (stat-only gate), the job must fail with
    // the book still in the source.
    std::fs::set_permissions(
        &fx.dst_root,
        std::os::unix::fs::PermissionsExt::from_mode(0o555),
    )
    .unwrap();
    run_move_job(&fx.db, &dir).await;
    std::fs::set_permissions(
        &fx.dst_root,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let job = fx.db.get_job(job_id).await.unwrap();
    assert_ne!(job.state, "done", "job failed: {job:?}");
    let row = file_row(&fx.db, fx.mover_file_id).await;
    assert_eq!(row.collection_id, fx.src_coll_id, "row stays in source");
    assert!(
        fx.src_root.join("sub/mover.epub").exists(),
        "source bytes untouched"
    );
    assert!(
        !fx.dst_root.join("sub/mover.epub").exists(),
        "no dest copy left"
    );
}

#[tokio::test]
async fn unknown_mode_stays_422() {
    let fx = physical_fixture().await;
    let body = serde_json::json!({"book_uuids": [fx.mover_uuid], "dest_collection": "dst-phys", "mode": "explode"});
    let (s, v) = post_json_value(
        fx.app.clone(),
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        &body,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    assert_eq!(v["title"], "not_yet_supported");
}
