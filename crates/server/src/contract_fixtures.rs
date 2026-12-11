//! Contract two-user fixture (alice/bob + admin).

use axum::Router;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, StatusCode, header};
use lgl_core::CollectionMode;
use std::net::SocketAddr;

use crate::app::build_router;
use crate::contract_client::{get_with_cookie, send};
use crate::state::AppState;
pub(crate) fn temp_app() -> (tempfile::TempDir, Router) {
    let dir = tempfile::tempdir().unwrap();
    let app = build_router(AppState::new(dir.path().to_path_buf()));
    let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    (dir, app)
}

pub(crate) async fn db_app(https_enforced: bool) -> (tempfile::TempDir, lgl_storage::Db, Router) {
    let dir = tempfile::tempdir().unwrap();
    let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let state = AppState::with_db(dir.path().to_path_buf(), db.clone(), https_enforced);
    let app = build_router(state);
    let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    (dir, db, app)
}

pub(crate) async fn seed_user(
    db: &lgl_storage::Db,
    username: &str,
    password: &str,
    role: &str,
) -> lgl_storage::UserRow {
    let hash = lgl_auth::hash_password(password).unwrap();
    db.create_user(username, None, &hash, role).await.unwrap()
}

pub(crate) fn cookie_from(headers: &HeaderMap) -> String {
    headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

pub(crate) async fn login_ok(app: Router, username: &str, password: &str) -> (HeaderMap, Vec<u8>) {
    let body = serde_json::json!({"username": username, "password": password}).to_string();
    let (status, headers, resp) =
        send(app, "POST", "/api/v1/auth/login", None, None, Some(&body)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "login ok: {:?}",
        String::from_utf8_lossy(&resp)
    );
    (headers, resp)
}

pub(crate) fn epub_bytes() -> Vec<u8> {
    let mut v = vec![0x50, 0x4B, 0x03, 0x04];
    v.extend_from_slice(b"epub-bytes-here");
    v.resize(2048, 0xAB);
    v
}

pub(crate) fn png_bytes() -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.extend_from_slice(b"fake-png-cover-data");
    v
}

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
    let alice = seed_user(&db, "alice", "alice-password-123", "user").await;
    let bob = seed_user(&db, "bob", "bob-password-123", "user").await;
    seed_user(&db, "admin", "admin-password-123", "admin").await;
    let alice_root = dir.path().join("lib-alice");
    let bob_root = dir.path().join("lib-bob");
    std::fs::create_dir_all(&alice_root).unwrap();
    std::fs::create_dir_all(&bob_root).unwrap();
    let alice_coll = db
        .create_collection(
            "alice-priv",
            alice_root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    let bob_coll = db
        .create_collection(
            "bob-priv",
            bob_root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(alice_coll.id, alice.id, "write", Some("test"))
        .await
        .unwrap();
    db.grant_access(bob_coll.id, bob.id, "read", Some("test"))
        .await
        .unwrap();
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

    let (ah, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
    let alice_cookie = cookie_from(&ah);
    let (bh, _) = login_ok(app.clone(), "bob", "bob-password-123").await;
    let bob_cookie = cookie_from(&bh);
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

pub(crate) async fn seed_token(
    db: &lgl_storage::Db,
    user_id: i64,
    scopes: &str,
    expires_at: Option<&str>,
) -> (lgl_storage::TokenRow, String) {
    let (presented, prefix, token_hash) = lgl_auth::mint_token();
    let row = db
        .create_token(user_id, "test", &prefix, &token_hash, scopes, expires_at)
        .await
        .unwrap();
    (row, presented)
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

pub(crate) async fn collection_uuid_of(app: Router, cookie: &str) -> String {
    let (s, _, body) = get_with_cookie(app, "/api/v1/collections", Some(cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
    cols.as_array().unwrap()[0]["uuid"]
        .as_str()
        .unwrap()
        .to_string()
}
