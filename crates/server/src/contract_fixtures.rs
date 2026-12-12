//! Contract two-user fixture (alice/bob + admin).

use axum::Router;
use axum::http::StatusCode;

use crate::contract_client::send;
pub(crate) use crate::test_build::{epub_bytes, png_bytes};
pub(crate) use crate::test_extra::{collection_uuid_via_api as collection_uuid_of, seed_token};
use crate::test_library::{alice_bob_cookies, seed_library_users, two_private_collections};
pub(crate) use crate::test_support::{db_app, seed_user, temp_app};

pub(crate) struct Fx {
    pub(crate) _dir: tempfile::TempDir,
    pub(crate) db: lgl_storage::Db,
    pub(crate) app: Router,
    pub(crate) alice_cookie: String,
    pub(crate) bob_cookie: String,
    pub(crate) alice_book_uuid: String,
    pub(crate) bob_book_uuid: String,
    pub(crate) alice_book_id: i64,
    pub(crate) bob_file_id: i64,
    pub(crate) alice_file_id: i64,
    pub(crate) bob_coll_uuid: String,
}

pub(crate) async fn fixture() -> Fx {
    let (dir, db, app) = db_app(true).await;
    let (alice, bob, _admin) = seed_library_users(&db).await;
    let alice_root = dir.path().join("lib-alice");
    let bob_root = dir.path().join("lib-bob");
    std::fs::create_dir_all(&alice_root).unwrap();
    std::fs::create_dir_all(&bob_root).unwrap();
    let (alice_coll, bob_coll) = two_private_collections(
        &db,
        &alice,
        &bob,
        alice_root.to_str().unwrap(),
        bob_root.to_str().unwrap(),
        "write",
        "read",
    )
    .await;
    let zed = db.ensure_author("Zed Author").await.unwrap();

    async fn add_book(
        db: &lgl_storage::Db,
        title: &str,
        coll_id: i64,
        rel: &str,
        root: &std::path::Path,
        author_id: i64,
    ) -> (lgl_storage::BookRow, lgl_storage::BookFileRow) {
        let book = db
            .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
            .await
            .unwrap();
        db.link_author(book.id, author_id, 0).await.unwrap();
        let bytes = epub_bytes();
        let file = db
            .insert_file(
                book.id,
                coll_id,
                rel,
                rel,
                "epub",
                bytes.len() as i64,
                1,
                &format!("fp-{title}"),
                None,
            )
            .await
            .unwrap();
        std::fs::write(root.join(rel), &bytes).unwrap();
        (book, file)
    }

    let (alice_book, alice_file) = add_book(
        &db,
        "Alice Zebra",
        alice_coll.id,
        "alice.epub",
        &alice_root,
        zed,
    )
    .await;
    let (bob_book, bob_file) =
        add_book(&db, "Bob Zebra", bob_coll.id, "bob.epub", &bob_root, zed).await;
    // Bob's cover from his own file (content-addressed cache).
    let cache_dir = dir.path().join("cache");
    std::fs::create_dir_all(&cache_dir).unwrap();
    let cover_name = "b".repeat(64) + ".png";
    std::fs::write(cache_dir.join(&cover_name), png_bytes()).unwrap();
    db.upsert_asset(bob_book.id, "cover", "orig", &cover_name, Some(bob_file.id))
        .await
        .unwrap();

    let (alice_cookie, bob_cookie) = alice_bob_cookies(app.clone()).await;
    Fx {
        _dir: dir,
        db,
        app,
        alice_cookie,
        bob_cookie,
        alice_book_uuid: alice_book.uuid,
        bob_book_uuid: bob_book.uuid,
        alice_book_id: alice_book.id,
        bob_file_id: bob_file.id,
        alice_file_id: alice_file.id,
        bob_coll_uuid: bob_coll.uuid,
    }
}

/// POST one login attempt; returns status + headers + body.
pub(crate) async fn login_request(
    app: Router,
    username: &str,
    password: &str,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let body = serde_json::json!({"username": username, "password": password}).to_string();
    send(app, "POST", "/api/v1/auth/login", None, None, Some(&body)).await
}

/// Lock `book_id` to the given `metadata_locked_json` value (SQL, the
/// way the app tests do it).
pub(crate) async fn lock_book(db: &lgl_storage::Db, book_id: i64, locked_json: &str) {
    sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
        .bind(locked_json)
        .bind(book_id)
        .execute(db.pool())
        .await
        .unwrap();
}

pub(crate) async fn create_shelf(app: Router, cookie: &str, name: &str) -> String {
    let body = serde_json::json!({"name": name}).to_string();
    let (status, _, resp) = send(
        app,
        "POST",
        "/api/v1/shelves",
        Some(cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    serde_json::from_slice::<serde_json::Value>(&resp).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_string()
}
