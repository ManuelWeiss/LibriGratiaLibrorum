//! The [`file_fixture`] builder (books with real on-disk files).

use axum::Router;
use lgl_core::CollectionMode;

use crate::test_build::{add_book, epub_bytes, mobi_bytes, png_bytes};
use crate::test_support::{cookie_from, db_app, login_ok, seed_user};

pub(crate) struct FileFixture {
    pub(crate) _dir: tempfile::TempDir,
    pub(crate) db: lgl_storage::Db,
    pub(crate) app: Router,
    pub(crate) alice_cookie: String,
    pub(crate) bob_cookie: String,
    pub(crate) alice_book_uuid: String,
    pub(crate) alice_file_id: i64,
    pub(crate) bob_book_uuid: String,
    pub(crate) bob_file_id: i64,
    pub(crate) both_book_uuid: String,
    pub(crate) both_alice_file_id: i64,
    pub(crate) both_bob_file_id: i64,
    pub(crate) lying_book_uuid: String,
    pub(crate) lying_file_id: i64,
    pub(crate) epub_lying_book_uuid: String,
    pub(crate) epub_lying_file_id: i64,
    pub(crate) ghost_book_uuid: String,
    pub(crate) ghost_file_id: i64,
    pub(crate) nocache_book_uuid: String,
}

pub(crate) async fn file_fixture() -> FileFixture {
    let (dir, db, app) = db_app(true).await;
    let alice = seed_user(&db, "alice", "alice-password-123", "user").await;
    let bob = seed_user(&db, "bob", "bob-password-123", "user").await;
    let alice_root = dir.path().join("lib-alice");
    let bob_root = dir.path().join("lib-bob");
    std::fs::create_dir_all(alice_root.join("sub")).unwrap();
    std::fs::create_dir_all(bob_root.join("sub")).unwrap();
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
    db.grant_access(alice_coll.id, alice.id, "read", Some("test"))
        .await
        .unwrap();
    db.grant_access(bob_coll.id, bob.id, "read", Some("test"))
        .await
        .unwrap();

    let epub = epub_bytes();
    let mobi = mobi_bytes();
    let (alice_book, alice_file) = add_book(
        &db,
        "Alice Only",
        alice_coll.id,
        "alice.epub",
        "epub",
        &epub,
        &alice_root,
        true,
    )
    .await;
    let (bob_book, bob_file) = add_book(
        &db,
        "Bob Only",
        bob_coll.id,
        "sub/bob.epub",
        "epub",
        &epub,
        &bob_root,
        true,
    )
    .await;
    // One book, one file per private collection.
    let both_book = db
        .insert_book("Both Worlds", "both worlds", None, None, None, None, None)
        .await
        .unwrap();
    let both_alice_file = db
        .insert_file(
            both_book.id,
            alice_coll.id,
            "both-a.epub",
            "both-a.epub",
            "epub",
            epub.len() as i64,
            1,
            "fp-ba",
            None,
        )
        .await
        .unwrap();
    std::fs::write(alice_root.join("both-a.epub"), &epub).unwrap();
    let both_bob_file = db
        .insert_file(
            both_book.id,
            bob_coll.id,
            "both-b.epub",
            "both-b.epub",
            "epub",
            epub.len() as i64,
            1,
            "fp-bb",
            None,
        )
        .await
        .unwrap();
    std::fs::write(bob_root.join("both-b.epub"), &epub).unwrap();
    // Extension lying about content: `.epub` name, MOBI bytes.
    let (lying_book, lying_file) = add_book(
        &db,
        "Lying Epub",
        bob_coll.id,
        "lying.epub",
        "mobi",
        &mobi,
        &bob_root,
        true,
    )
    .await;
    // And the reverse: `.mobi` name, EPUB (zip) bytes.
    let (epub_lying_book, epub_lying_file) = add_book(
        &db,
        "Lying Mobi",
        bob_coll.id,
        "lying.mobi",
        "epub",
        &epub,
        &bob_root,
        true,
    )
    .await;
    // Present in the DB, absent on disk.
    let (ghost_book, ghost_file) = add_book(
        &db,
        "Ghost Book",
        bob_coll.id,
        "ghost.epub",
        "epub",
        &epub,
        &bob_root,
        false,
    )
    .await;
    // Present file + cover asset, but no cache file written.
    let (nocache_book, nocache_file) = add_book(
        &db,
        "No Cache Cover",
        bob_coll.id,
        "nocache.epub",
        "epub",
        &epub,
        &bob_root,
        true,
    )
    .await;
    let nocache_cover_name = "c".repeat(64) + ".png";
    db.upsert_asset(
        nocache_book.id,
        "cover",
        "orig",
        &nocache_cover_name,
        Some(nocache_file.id),
    )
    .await
    .unwrap();

    // Covers: bob_book from bob's own file; both_book only from
    // alice's file (bob sees the book via his own file, but must
    // not get the cover).
    let cache_dir = dir.path().join("cache");
    std::fs::create_dir_all(&cache_dir).unwrap();
    let bob_cover_name = "b".repeat(64) + ".png";
    std::fs::write(cache_dir.join(&bob_cover_name), png_bytes()).unwrap();
    db.upsert_asset(
        bob_book.id,
        "cover",
        "orig",
        &bob_cover_name,
        Some(bob_file.id),
    )
    .await
    .unwrap();
    let both_cover_name = "a".repeat(64) + ".png";
    std::fs::write(cache_dir.join(&both_cover_name), png_bytes()).unwrap();
    db.upsert_asset(
        both_book.id,
        "cover",
        "orig",
        &both_cover_name,
        Some(both_alice_file.id),
    )
    .await
    .unwrap();

    let (ah, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
    let alice_cookie = cookie_from(&ah);
    let (bh, _) = login_ok(app.clone(), "bob", "bob-password-123").await;
    let bob_cookie = cookie_from(&bh);
    seed_user(&db, "admin", "admin-password-123", "admin").await;

    FileFixture {
        _dir: dir,
        db,
        app,
        alice_cookie,
        bob_cookie,
        alice_book_uuid: alice_book.uuid,
        alice_file_id: alice_file.id,
        bob_book_uuid: bob_book.uuid,
        bob_file_id: bob_file.id,
        both_book_uuid: both_book.uuid,
        both_alice_file_id: both_alice_file.id,
        both_bob_file_id: both_bob_file.id,
        lying_book_uuid: lying_book.uuid,
        lying_file_id: lying_file.id,
        epub_lying_book_uuid: epub_lying_book.uuid,
        epub_lying_file_id: epub_lying_file.id,
        ghost_book_uuid: ghost_book.uuid,
        ghost_file_id: ghost_file.id,
        nocache_book_uuid: nocache_book.uuid,
    }
}
