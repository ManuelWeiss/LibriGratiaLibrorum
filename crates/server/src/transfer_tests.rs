//! Reference-transfer tests (plan §2.2): HTTP matrix + job execution.
//!
//! The fixture (`test_library::move_fixture`) nests `dst` under
//! `src` so every file is verifiably under both roots. Transfer
//! assertions run the real 202 + background job path (Worker
//! driven directly, never the spawned loop — same as `worker_tests`)
//! and check the landed state in SQL (no byte inspection).

use axum::http::StatusCode;

use crate::test_build::post_json_value;
use crate::test_extra::outbox_count;
use crate::test_library::move_fixture;
use crate::test_support::*;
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

async fn move_ok(app: axum::Router, cookie: &str, books: &[String]) -> serde_json::Value {
    let body =
        serde_json::json!({"book_uuids": books, "dest_collection": "dst", "mode": "transfer"});
    let (s, v) = post_json_value(app, "/api/v1/books/move", Some(cookie), &body).await;
    assert_eq!(s, StatusCode::ACCEPTED, "move request: {v}");
    v
}

#[tokio::test]
async fn transfer_reassigns_row_and_stays_sorted() {
    let fx = move_fixture().await;
    let dir = fx._dir.path().to_path_buf();
    let v = move_ok(
        fx.app.clone(),
        &fx.alice_cookie,
        std::slice::from_ref(&fx.mover_uuid),
    )
    .await;
    assert_eq!(v["state"], "queued");
    let job_id = v["job_id"].as_i64().unwrap();
    let job = fx.db.get_job(job_id).await.unwrap();
    assert_eq!(job.kind, "move_files");
    // The move enqueued over HTTP carries the caller's id.
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    assert_eq!(job.initiator_user_id, Some(alice.id));
    // The request enqueued exactly one job; no move yet (the file is
    // still served under its source row).
    assert_eq!(job.state, "queued");
    run_move_job(&fx.db, &dir).await;
    assert_eq!(fx.db.get_job(job_id).await.unwrap().state, "done");
    let row =
        sqlx::query_as::<_, lgl_storage::BookFileRow>("SELECT * FROM book_files WHERE id = ?")
            .bind(fx.mover_file_id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    assert_eq!(row.collection_id, fx.dst_coll_id);
    assert_eq!(row.rel_path_raw, "mover.epub");
    assert_eq!(row.rel_path_norm, "mover.epub");
    assert_eq!(row.book_id, fx.mover_book_id, "book identity survives");
    // Transferred marker records the source (collection, path, hash).
    let marker: Option<String> =
        sqlx::query_scalar("SELECT transferred_from_json FROM book_files WHERE id = ?")
            .bind(fx.mover_file_id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    let marker = marker.expect("transfer stamps the marker");
    let v: serde_json::Value = serde_json::from_str(&marker).unwrap();
    assert_eq!(v["v"], 1);
    assert_eq!(
        v["transferred_from"],
        serde_json::json!([{
            "collection_id": fx.src_coll_id,
            "rel_path_raw": "dst-lib/mover.epub",
            "rel_path_norm": "dst-lib/mover.epub",
            "content_hash": fx.mover_hash.clone()
        }])
    );
    assert_eq!(outbox_count(&fx.db, "file.moved").await, 1);
    let payload: String = sqlx::query_scalar(
        "SELECT payload_json FROM outbox WHERE topic = 'file.moved' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    assert!(payload.contains(&fx.mover_file_id.to_string()), "{payload}");
    assert!(payload.contains("mover.epub"), "{payload}");
}

#[tokio::test]
async fn transfer_joins_destination_book_on_exact_hash() {
    let fx = move_fixture().await;
    let dir = fx._dir.path().to_path_buf();
    move_ok(
        fx.app.clone(),
        &fx.alice_cookie,
        std::slice::from_ref(&fx.joiner_uuid),
    )
    .await;
    run_move_job(&fx.db, &dir).await;
    // The joiner file joins the Dst Twin book (same bytes at the
    // destination); the source title still exists as a book row but
    // holds zero files (books are never deleted by a transfer).
    let twin_id: i64 = sqlx::query_scalar("SELECT id FROM books WHERE uuid = ?")
        .bind(&fx.dst_twin_uuid)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let files: Vec<(i64, i64, String)> = sqlx::query_as(
        "SELECT id, book_id, rel_path_raw FROM book_files WHERE book_id = ? ORDER BY rel_path_raw",
    )
    .bind(twin_id)
    .fetch_all(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(files.len(), 2);
    assert!(files.iter().any(|(_, _, r)| r == "joiner.epub"));
    assert!(files.iter().any(|(_, _, r)| r == "twin.epub"));
    assert!(files.iter().all(|(_, b, _)| *b == twin_id));
    let source_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM book_files bf JOIN books b ON b.id = bf.book_id WHERE b.uuid = ?",
    )
    .bind(&fx.joiner_uuid)
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(source_rows, 0, "source row joined the twin book");
    // The moved joiner row carries the marker for the source.
    let marker: Option<String> = sqlx::query_scalar(
        "SELECT transferred_from_json FROM book_files WHERE book_id = ? AND rel_path_raw = 'joiner.epub'",
    )
    .bind(twin_id)
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    let marker = marker.expect("joined row carries the marker");
    let v: serde_json::Value = serde_json::from_str(&marker).unwrap();
    assert_eq!(v["transferred_from"][0]["collection_id"], fx.src_coll_id);
    assert_eq!(
        v["transferred_from"][0]["rel_path_raw"],
        "dst-lib/joiner.epub"
    );
    assert_eq!(v["transferred_from"][0]["content_hash"], fx.twin_hash);
}

#[tokio::test]
async fn transfer_collapses_row_into_existing_alias_path() {
    let fx = move_fixture().await;
    let dir = fx._dir.path().to_path_buf();
    // The destination already tracks the same bytes at the alias
    // path (dest scanned the same absolute file). Transferring the
    // source row must collapse it into the dest row (source row
    // deleted, marker appended to the survivor) rather than fail.
    let alias_coll_id = fx.dst_coll_id;
    let anchor = fx
        .db
        .insert_book("Anchor", "anchor", None, None, None, None, None)
        .await
        .unwrap();
    fx.db
        .insert_file(
            anchor.id,
            alias_coll_id,
            "mover.epub",
            "mover.epub",
            "epub",
            10,
            1,
            "fp-anchor",
            Some(&fx.mover_hash),
        )
        .await
        .unwrap();
    move_ok(
        fx.app.clone(),
        &fx.alice_cookie,
        std::slice::from_ref(&fx.mover_uuid),
    )
    .await;
    run_move_job(&fx.db, &dir).await;
    // Source row is gone; the alias-path row fronts the bytes and
    // carries the source marker.
    let source_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM book_files WHERE collection_id = ? AND rel_path_raw = 'dst-lib/mover.epub'",
    )
    .bind(fx.src_coll_id)
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(source_rows, 0);
    let marker: Option<String> = sqlx::query_scalar(
        "SELECT transferred_from_json FROM book_files WHERE book_id = ? AND rel_path_raw = 'mover.epub'",
    )
    .bind(anchor.id)
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    let marker = marker.expect("alias survivor carries the marker");
    let v: serde_json::Value = serde_json::from_str(&marker).unwrap();
    assert_eq!(v["transferred_from"][0]["collection_id"], fx.src_coll_id);
    assert_eq!(
        v["transferred_from"][0]["rel_path_raw"],
        "dst-lib/mover.epub"
    );
    // The source book is left untouched (no delete of book rows).
    let book_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM books WHERE uuid = ?")
        .bind(&fx.mover_uuid)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(book_count, 1);
}

#[tokio::test]
async fn move_rejects_with_matrix_and_zero_writes() {
    let fx = move_fixture().await;
    let app = fx.app.clone();
    // Logged out: 401.
    let body = serde_json::json!({"book_uuids": [fx.mover_uuid], "dest_collection": "dst", "mode": "transfer"});
    let (s, v) = post_json_value(app.clone(), "/api/v1/books/move", None, &body).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(v["title"], "unauthenticated");
    // Invisible book for bob (only in src) is the identical 404 as a
    // nonexistent uuid (byte-identical bodies).
    let bob_body = serde_json::json!({"book_uuids": [fx.mover_uuid], "dest_collection": "dst", "mode": "transfer"});
    let (s1, _, b1) = send(
        app.clone(),
        "POST",
        "/api/v1/books/move",
        Some(&fx.bob_cookie),
        None,
        Some(&bob_body.to_string()),
    )
    .await;
    let ghost_body = serde_json::json!({"book_uuids": ["00000000-0000-7000-8000-0000000000ff"], "dest_collection": "dst", "mode": "transfer"});
    let (s2, _, b2) = send(
        app.clone(),
        "POST",
        "/api/v1/books/move",
        Some(&fx.bob_cookie),
        None,
        Some(&ghost_body.to_string()),
    )
    .await;
    assert_eq!(s1, StatusCode::NOT_FOUND);
    assert_eq!(s1, s2);
    assert_eq!(b1, b2, "invisible == nonexistent, byte-identical");
    // Unknown mode (after auth): 422, "not yet supported", no enqueue.
    // (`physical`/`copy` are real modes now — this fixture's
    // destination is readonly, so they answer `not_editable` instead;
    // see `physical_tests` for the managed happy paths.)
    let bad_mode = serde_json::json!({"book_uuids": [fx.mover_uuid], "dest_collection": "dst", "mode": "explode"});
    let (s, v) = post_json_value(
        app.clone(),
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        &bad_mode,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["title"], "not_yet_supported");
    assert!(v["detail"].as_str().unwrap().contains("not yet supported"));
    let jobs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE kind = 'move_files'")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(jobs, 0, "rejected requests never enqueue");
    // Destination bob can read but not write => generic 422. The
    // book (Dst Twin, visible to bob via a dst file) is visible, so
    // only the write check can fail.
    let bob_dest = serde_json::json!({"book_uuids": [fx.dst_twin_uuid], "dest_collection": "dst", "mode": "transfer"});
    let (s, v) = post_json_value(
        app.clone(),
        "/api/v1/books/move",
        Some(&fx.bob_cookie),
        &bob_dest,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["title"], "not_editable");
    // Collection bob cannot read at all == nonexistent (identical 404).
    let ghost_coll = serde_json::json!({"book_uuids": [fx.mover_uuid], "dest_collection": "src", "mode": "transfer"});
    let (s1, _, b1) = send(
        app.clone(),
        "POST",
        "/api/v1/books/move",
        Some(&fx.bob_cookie),
        None,
        Some(&ghost_coll.to_string()),
    )
    .await;
    let ghost2 = serde_json::json!({"book_uuids": [fx.mover_uuid], "dest_collection": "nope", "mode": "transfer"});
    let (_s2, _, b2) = send(
        app.clone(),
        "POST",
        "/api/v1/books/move",
        Some(&fx.bob_cookie),
        None,
        Some(&ghost2.to_string()),
    )
    .await;
    assert_eq!(s1, StatusCode::NOT_FOUND);
    assert_eq!(
        b1, b2,
        "invisible collection == nonexistent, byte-identical"
    );
    // Empty/oversized batches are 400 (mode does not mask them).
    for bad in [
        serde_json::json!({"book_uuids": [], "dest_collection": "dst", "mode": "transfer"}),
        serde_json::json!({"book_uuids": [" "], "dest_collection": "dst", "mode": "transfer"}),
        serde_json::json!({"book_uuids": vec!["x".to_string(); 101], "dest_collection": "dst", "mode": "transfer"}),
    ] {
        let (s, v) = post_json_value(
            app.clone(),
            "/api/v1/books/move",
            Some(&fx.alice_cookie),
            &bad,
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(v["title"], "invalid_input");
    }
    let jobs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE kind = 'move_files'")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(jobs, 0, "the whole matrix wrote nothing");
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_files WHERE collection_id = ?")
        .bind(fx.src_coll_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(rows, 2, "source rows untouched");
}

#[tokio::test]
async fn transfer_requires_read_on_every_source_collection() {
    let fx = move_fixture().await;
    let dir = fx._dir.path().to_path_buf();
    // A third collection bob may write (nested under `dst`), plus a
    // book visible to bob through a `dst` file but holding another
    // present file under `src` (which bob cannot read). The move to
    // bob's writable collection must fail with the generic 422 —
    // a whole-book move needs read on EVERY source collection.
    let bob = fx.db.get_user_by_name("bob").await.unwrap();
    let bob_sub_root = fx.dst_root.join("bob-sub-lib");
    std::fs::create_dir_all(&bob_sub_root).unwrap();
    let bob_sub = fx
        .db
        .create_collection(
            "bob-sub",
            bob_sub_root.to_str().unwrap(),
            lgl_core::CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    fx.db
        .grant_access(bob_sub.id, bob.id, "write", Some("test"))
        .await
        .unwrap();
    let bytes = {
        let mut b = crate::test_build::epub_bytes();
        b.extend_from_slice(b"mixed");
        b
    };
    let hash = blake3::hash(&bytes).to_hex().to_string();
    std::fs::write(bob_sub_root.join("mixed.epub"), &bytes).unwrap();
    let mixed = fx
        .db
        .insert_book("Mixed", "mixed", None, None, None, None, None)
        .await
        .unwrap();
    fx.db
        .insert_file(
            mixed.id,
            fx.dst_coll_id,
            "bob-sub-lib/mixed.epub",
            "bob-sub-lib/mixed.epub",
            "epub",
            bytes.len() as i64,
            1,
            "fp-mixed-dst",
            Some(&hash),
        )
        .await
        .unwrap();
    fx.db
        .insert_file(
            mixed.id,
            fx.src_coll_id,
            "dst-lib/bob-sub-lib/mixed.epub",
            "dst-lib/bob-sub-lib/mixed.epub",
            "epub",
            bytes.len() as i64,
            1,
            "fp-mixed-src",
            Some(&hash),
        )
        .await
        .unwrap();
    let body = serde_json::json!({"book_uuids": [mixed.uuid], "dest_collection": "bob-sub", "mode": "transfer"});
    let (s, v) = post_json_value(
        fx.app.clone(),
        "/api/v1/books/move",
        Some(&fx.bob_cookie),
        &body,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["title"], "not_editable");
    // The initiator with full rights transfers it fine and the job
    // runs (proves the 422 above was the bob-specific grant).
    let alice_body = serde_json::json!({"book_uuids": [mixed.uuid], "dest_collection": "dst", "mode": "transfer"});
    let (s, v) = post_json_value(
        fx.app.clone(),
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        &alice_body,
    )
    .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    run_move_job(&fx.db, &dir).await;
    assert_eq!(
        fx.db
            .get_job(v["job_id"].as_i64().unwrap())
            .await
            .unwrap()
            .state,
        "done"
    );
}

#[tokio::test]
async fn transfer_file_not_under_dest_root_rejected() {
    let fx = move_fixture().await;
    // A present file whose absolute path is not under `dst`.
    let book = fx
        .db
        .insert_book("Outside", "outside", None, None, None, None, None)
        .await
        .unwrap();
    fx.db
        .insert_file(
            book.id,
            fx.src_coll_id,
            "elsewhere.epub",
            "elsewhere.epub",
            "epub",
            10,
            1,
            "fp-outside",
            Some(&fx.mover_hash),
        )
        .await
        .unwrap();
    let body = serde_json::json!({"book_uuids": [book.uuid], "dest_collection": "dst", "mode": "transfer"});
    let (s, v) = post_json_value(
        fx.app.clone(),
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        &body,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["title"], "not_editable");
    let jobs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE kind = 'move_files'")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(jobs, 0, "nothing enqueued for an infeasible transfer");
}

#[tokio::test]
async fn transfer_moves_whole_book_and_keeps_missing() {
    let fx = move_fixture().await;
    let dir = fx._dir.path().to_path_buf();
    // Second present file + one missing file on the mover book: both
    // presents move, the missing one stays (split precedent).
    let second_bytes = {
        let mut b = crate::test_build::epub_bytes();
        b.extend_from_slice(b"second");
        b
    };
    let second_hash = blake3::hash(&second_bytes).to_hex().to_string();
    let second = fx
        .db
        .insert_file(
            fx.mover_book_id,
            fx.src_coll_id,
            "dst-lib/second.epub",
            "dst-lib/second.epub",
            "epub",
            second_bytes.len() as i64,
            1,
            "fp-mover-second",
            Some(&second_hash),
        )
        .await
        .unwrap();
    std::fs::write(fx.dst_root.join("second.epub"), &second_bytes).unwrap();
    let missing = fx
        .db
        .insert_file(
            fx.mover_book_id,
            fx.src_coll_id,
            "gone.epub",
            "gone.epub",
            "epub",
            10,
            1,
            "fp-mover-gone",
            None,
        )
        .await
        .unwrap();
    fx.db.mark_missing(&[missing.id]).await.unwrap();
    move_ok(
        fx.app.clone(),
        &fx.alice_cookie,
        std::slice::from_ref(&fx.mover_uuid),
    )
    .await;
    run_move_job(&fx.db, &dir).await;
    for fid in [fx.mover_file_id, second.id] {
        let coll: i64 = sqlx::query_scalar("SELECT collection_id FROM book_files WHERE id = ?")
            .bind(fid)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
        assert_eq!(coll, fx.dst_coll_id, "file {fid} moved");
    }
    let (coll, status): (i64, String) =
        sqlx::query_as("SELECT collection_id, status FROM book_files WHERE id = ?")
            .bind(missing.id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    assert_eq!(coll, fx.src_coll_id, "missing file stays");
    assert_eq!(status, "missing");
    assert_eq!(outbox_count(&fx.db, "file.moved").await, 2);
}
