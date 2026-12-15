//! DELETE /api/v1/collections/{name} contract tests.
//!
//! Owner/admin-only unregister with the orphan cascade: orphan books
//! go with their file/shelf-membership rows, books with files in
//! other collections keep the book and drop only this collection's
//! file rows, shelf rows stay (emptied shelves are valid), and
//! files on disk are never touched (byte-identical after DELETE,
//! managed collections included). Invisible/nonexistent collections
//! are the identical 404; a visible non-owner is 403; a scan in
//! progress is 409; logged-out is the identical 401.
use axum::http::StatusCode;
use lgl_core::CollectionMode;

use crate::contract_client::*;
use crate::contract_spec::*;
use crate::test_build::epub_bytes;
use crate::test_extra::{make_shelf, search_json};
use crate::test_library::{alice_bob_cookies, seed_library_users};
use crate::test_support::{cookie_from, db_app, login_ok};

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn collections_delete_contract() {
    let (dir, db, app) = db_app(true).await;
    let (alice, bob, admin) = seed_library_users(&db).await;
    let (admin_headers, _) = login_ok(app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&admin_headers);
    let (alice_cookie, bob_cookie) = alice_bob_cookies(app.clone()).await;
    let spec = served_spec(app.clone()).await;
    const PATH: &str = "/api/v1/collections/{name}";

    let del_root = dir.path().join("del-coll");
    let keep_root = dir.path().join("keep-coll");
    let secret_root = dir.path().join("secret-coll");
    for root in [&del_root, &keep_root, &secret_root] {
        std::fs::create_dir_all(root).unwrap();
    }
    // del-coll is MANAGED on purpose: even for managed collections
    // the filesystem must be left byte-identical after DELETE.
    let del_coll = db
        .create_collection(
            "del-coll",
            del_root.to_str().unwrap(),
            CollectionMode::Managed,
            false,
            Some(&alice.uuid),
        )
        .await
        .unwrap();
    let keep_coll = db
        .create_collection(
            "keep-coll",
            keep_root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            Some(&admin.uuid),
        )
        .await
        .unwrap();
    let secret_coll = db
        .create_collection(
            "secret-coll",
            secret_root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            Some(&bob.uuid),
        )
        .await
        .unwrap();
    db.grant_access(del_coll.id, alice.id, "write", Some("test"))
        .await
        .unwrap();
    db.grant_access(del_coll.id, bob.id, "read", Some("test"))
        .await
        .unwrap();
    db.grant_access(keep_coll.id, alice.id, "write", Some("test"))
        .await
        .unwrap();
    db.grant_access(keep_coll.id, bob.id, "read", Some("test"))
        .await
        .unwrap();
    db.grant_access(secret_coll.id, bob.id, "write", Some("test"))
        .await
        .unwrap();

    async fn add_file(
        db: &lgl_storage::Db,
        title: &str,
        coll_id: i64,
        rel: &str,
        root: &std::path::Path,
    ) -> (lgl_storage::BookRow, Vec<u8>) {
        let book = db
            .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
            .await
            .unwrap();
        let bytes = epub_bytes();
        db.insert_file(
            book.id,
            coll_id,
            rel,
            rel,
            "epub",
            bytes.len() as i64,
            1,
            &format!("fp-{title}-{rel}"),
            None,
        )
        .await
        .unwrap();
        std::fs::write(root.join(rel), &bytes).unwrap();
        (book, bytes)
    }

    let (orphan_one, bytes_o1) =
        add_file(&db, "Orphan One", del_coll.id, "orphan1.epub", &del_root).await;
    let (orphan_two, bytes_o2) =
        add_file(&db, "Orphan Two", del_coll.id, "orphan2.epub", &del_root).await;
    // Shared book: one file in each of del-coll and keep-coll.
    let shared = db
        .insert_book("Shared Book", "shared book", None, None, None, None, None)
        .await
        .unwrap();
    let bytes_shared_del = epub_bytes();
    db.insert_file(
        shared.id,
        del_coll.id,
        "shared-del.epub",
        "shared-del.epub",
        "epub",
        bytes_shared_del.len() as i64,
        1,
        "fp-shared-del",
        None,
    )
    .await
    .unwrap();
    std::fs::write(del_root.join("shared-del.epub"), &bytes_shared_del).unwrap();
    let bytes_shared_keep = epub_bytes();
    db.insert_file(
        shared.id,
        keep_coll.id,
        "shared-keep.epub",
        "shared-keep.epub",
        "epub",
        bytes_shared_keep.len() as i64,
        1,
        "fp-shared-keep",
        None,
    )
    .await
    .unwrap();
    std::fs::write(keep_root.join("shared-keep.epub"), &bytes_shared_keep).unwrap();
    let (secret_book, bytes_secret) = add_file(
        &db,
        "Secret Book",
        secret_coll.id,
        "secret.epub",
        &secret_root,
    )
    .await;

    // Shelf holding an orphan (becomes an emptied shelf after DELETE).
    let shelf_uuid = make_shelf(app.clone(), &alice_cookie, "Doomed shelf", &orphan_one.uuid).await;

    // Immutable history: one outbox row + one done job. Neither has
    // an FK to the collection, so both must survive DELETE.
    sqlx::query("INSERT INTO outbox (topic, payload_json) VALUES ('scan.completed', '{\"collection_id\":1,\"generation\":1}')")
        .execute(db.pool())
        .await
        .unwrap();
    let job = db
        .enqueue_job(
            "scan_collection",
            "scan_collection:del-coll",
            r#"{"collection":"del-coll","deep":false}"#,
            0,
            3,
            0,
            None,
        )
        .await
        .unwrap();
    db.complete_job(job.id).await.unwrap();
    let outbox_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox")
        .fetch_one(db.pool())
        .await
        .unwrap();
    let jobs_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs")
        .fetch_one(db.pool())
        .await
        .unwrap();

    // Owner flags gate the UI Delete button (server re-checks all).
    let (status, _, body) =
        get_with_cookie(app.clone(), "/api/v1/collections", Some(&alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/collections", status, &body);
    let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let by_name = |n: &str| {
        cols.as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == n)
            .cloned()
    };
    assert_eq!(by_name("del-coll").unwrap()["owner"], true, "{cols}");
    assert_eq!(by_name("keep-coll").unwrap()["owner"], false, "{cols}");
    assert!(
        by_name("secret-coll").is_none(),
        "alice cannot see secret: {cols}"
    );
    let (status, _, body) =
        get_with_cookie(app.clone(), "/api/v1/collections", Some(&bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let bob_by_name = |n: &str| {
        cols.as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == n)
            .cloned()
    };
    assert_eq!(bob_by_name("del-coll").unwrap()["owner"], false, "{cols}");
    assert_eq!(bob_by_name("secret-coll").unwrap()["owner"], true, "{cols}");
    let (status, _, body) =
        get_with_cookie(app.clone(), "/api/v1/collections", Some(&admin_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
    for c in cols.as_array().unwrap() {
        assert_eq!(
            c["owner"], true,
            "admin is owner of every collection: {cols}"
        );
    }

    // Logged-out is the identical 401.
    let (s, h, b) = send(
        app.clone(),
        "DELETE",
        "/api/v1/collections/del-coll",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
    assert_declared_status(&spec, "delete", PATH, s);

    // Invisible and nonexistent are the identical 404 (deep compare).
    let (s, h, b) = send(
        app.clone(),
        "DELETE",
        "/api/v1/collections/secret-coll",
        Some(&alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let invisible = assert_problem(&spec, &h, &b, s);
    assert_eq!(invisible["title"], "not_found");
    assert_declared_status(&spec, "delete", PATH, s);
    let (s, h, b) = send(
        app.clone(),
        "DELETE",
        "/api/v1/collections/no-such-collection",
        Some(&alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let nonexistent = assert_problem(&spec, &h, &b, s);
    assert_eq!(nonexistent, invisible);

    // Visible but not owner (or admin) is 403 forbidden.
    let (s, h, b) = send(
        app.clone(),
        "DELETE",
        "/api/v1/collections/del-coll",
        Some(&bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "forbidden");
    assert_declared_status(&spec, "delete", PATH, s);
    let (s, h, b) = send(
        app.clone(),
        "DELETE",
        "/api/v1/collections/keep-coll",
        Some(&alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "forbidden");

    // Scan in progress is 409 rather than a half-delete.
    db.claim_scan(del_coll.id).await.unwrap();
    let (s, h, b) = send(
        app.clone(),
        "DELETE",
        "/api/v1/collections/del-coll",
        Some(&alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "conflict");
    assert!(
        v["detail"].as_str().unwrap().contains("scan in progress"),
        "{v}"
    );
    assert_declared_status(&spec, "delete", PATH, s);
    // Nothing was deleted: the collection and its books still read back.
    let (status, _, body) =
        get_with_cookie(app.clone(), "/api/v1/collections", Some(&alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        cols.as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "del-coll"),
        "{cols}"
    );
    db.release_scan(del_coll.id, "Completed").await.unwrap();

    // Owner delete is 204 with no body.
    let (status, _, resp) = send(
        app.clone(),
        "DELETE",
        "/api/v1/collections/del-coll",
        Some(&alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&resp)
    );
    assert_declared_status(&spec, "delete", PATH, status);
    assert!(resp.is_empty(), "204 has no body");

    // Collection gone from every list.
    let (status, _, body) =
        get_with_cookie(app.clone(), "/api/v1/collections", Some(&alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/collections", status, &body);
    let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        cols.as_array()
            .unwrap()
            .iter()
            .all(|c| c["name"] != "del-coll"),
        "{cols}"
    );
    // Books: orphans gone, shared survives via keep-coll.
    let (status, _, body) =
        get_with_cookie(app.clone(), "/api/v1/books", Some(&alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/books", status, &body);
    let books: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(books["total"], 1, "{books}");
    assert_eq!(books["items"][0]["title"], "Shared Book");
    // Shelf still exists but is empty.
    let (status, _, body) = get_with_cookie(
        app.clone(),
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/shelves/{uuid}", status, &body);
    let shelf: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(shelf["book_count"], 0, "{shelf}");
    assert!(shelf["books"].as_array().unwrap().is_empty());
    // FTS: orphan titles no longer match, shared still does.
    let after_orphan = search_json(app.clone(), "Orphan", Some(&alice_cookie)).await;
    assert_eq!(after_orphan["total"], 0, "{after_orphan}");
    let after_shared = search_json(app.clone(), "Shared", Some(&alice_cookie)).await;
    assert_eq!(after_shared["total"], 1, "{after_shared}");
    // Bob still sees secret + shared, never the orphans.
    let (status, _, body) = get_with_cookie(app.clone(), "/api/v1/books", Some(&bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let bob_books: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(bob_books["total"], 2, "{bob_books}");

    // Filesystem: every byte still on disk, managed included.
    assert!(del_root.is_dir());
    assert_eq!(
        std::fs::read(del_root.join("orphan1.epub")).unwrap(),
        bytes_o1
    );
    assert_eq!(
        std::fs::read(del_root.join("orphan2.epub")).unwrap(),
        bytes_o2
    );
    assert_eq!(
        std::fs::read(del_root.join("shared-del.epub")).unwrap(),
        bytes_shared_del
    );
    assert_eq!(
        std::fs::read(keep_root.join("shared-keep.epub")).unwrap(),
        bytes_shared_keep
    );
    assert_eq!(
        std::fs::read(secret_root.join("secret.epub")).unwrap(),
        bytes_secret
    );

    // Storage-level cascade: no dangling rows for the collection,
    // orphan books gone with all their relations, shared book kept
    // with only its keep-coll file, history untouched.
    let access_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM collection_access WHERE collection_id = ?")
            .bind(del_coll.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(access_count, 0);
    let file_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM book_files WHERE collection_id = ?")
            .bind(del_coll.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(file_count, 0);
    assert!(db.get_book(orphan_one.id).await.is_err());
    assert!(db.get_book(orphan_two.id).await.is_err());
    assert!(db.get_book(shared.id).await.is_ok());
    assert!(db.get_book(secret_book.id).await.is_ok());
    let shared_files: Vec<_> = db.list_files_by_collection(keep_coll.id).await.unwrap();
    assert_eq!(shared_files.len(), 1);
    assert_eq!(shared_files[0].book_id, shared.id);
    let fts_orphan: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM books_fts WHERE rowid IN (?, ?)")
            .bind(orphan_one.id)
            .bind(orphan_two.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(fts_orphan, 0, "FTS rows deleted by the books_ad trigger");
    let fts_shared: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM books_fts WHERE rowid = ?")
        .bind(shared.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(fts_shared, 1);
    let shelf_books_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM shelf_books")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(shelf_books_count, 0, "orphan membership cascaded away");
    let outbox_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(outbox_after, outbox_before, "outbox history untouched");
    let jobs_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(jobs_after, jobs_before, "job history untouched");

    // Admin unregisters Bob's secret-coll (owner flag true for admin).
    let (status, _, resp) = send(
        app.clone(),
        "DELETE",
        "/api/v1/collections/secret-coll",
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&resp)
    );
    assert_declared_status(&spec, "delete", PATH, status);
    let (status, _, body) = get_with_cookie(app.clone(), "/api/v1/books", Some(&bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let bob_books: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        bob_books["total"], 1,
        "only the shared book remains: {bob_books}"
    );
    assert_eq!(bob_books["items"][0]["title"], "Shared Book");
    assert!(secret_root.is_dir());
    assert_eq!(
        std::fs::read(secret_root.join("secret.epub")).unwrap(),
        bytes_secret
    );
}
