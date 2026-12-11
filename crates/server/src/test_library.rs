//! The [`library_fixture`] builder + the filename-fallback fixture.

use axum::Router;
use lgl_core::CollectionMode;

use crate::test_support::{cookie_from, db_app, login_ok, seed_user};

pub(crate) async fn library_fixture() -> (tempfile::TempDir, lgl_storage::Db, Router) {
    let (dir, db, app) = db_app(true).await;
    let alice = seed_user(&db, "alice", "alice-password-123", "user").await;
    let bob = seed_user(&db, "bob", "bob-password-123", "user").await;
    let admin = seed_user(&db, "admin", "admin-password-123", "admin").await;
    let alice_coll = db
        .create_collection(
            "alice-priv",
            "/lib/alice",
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    let bob_coll = db
        .create_collection(
            "bob-priv",
            "/lib/bob",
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
    let alice_book = db
        .insert_book("Alice Only", "alice only", None, None, None, None, None)
        .await
        .unwrap();
    db.insert_file(
        alice_book.id,
        alice_coll.id,
        "a.epub",
        "a.epub",
        "epub",
        1,
        1,
        "fp-a",
        None,
    )
    .await
    .unwrap();
    let bob_book = db
        .insert_book("Bob Only", "bob only", None, None, None, None, None)
        .await
        .unwrap();
    db.insert_file(
        bob_book.id,
        bob_coll.id,
        "b.epub",
        "b.epub",
        "epub",
        1,
        1,
        "fp-b",
        None,
    )
    .await
    .unwrap();
    // One book with a file in each private collection: visible to both,
    // each only via their own file.
    let both_book = db
        .insert_book("Both Worlds", "both worlds", None, None, None, None, None)
        .await
        .unwrap();
    db.insert_file(
        both_book.id,
        alice_coll.id,
        "both-a.epub",
        "both-a.epub",
        "epub",
        1,
        1,
        "fp-ba",
        None,
    )
    .await
    .unwrap();
    db.insert_file(
        both_book.id,
        bob_coll.id,
        "both-b.epub",
        "both-b.epub",
        "epub",
        1,
        1,
        "fp-bb",
        None,
    )
    .await
    .unwrap();
    let _ = admin;
    (dir, db, app)
}

pub(crate) async fn file_name_fixture()
-> (tempfile::TempDir, Router, String, String, String, String) {
    let (dir, db, app) = db_app(true).await;
    let alice = seed_user(&db, "alice", "alice-password-123", "user").await;
    let bob = seed_user(&db, "bob", "bob-password-123", "user").await;
    seed_user(&db, "admin", "admin-password-123", "admin").await;
    let alice_coll = db
        .create_collection(
            "alice-priv",
            "/lib/alice",
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    let bob_coll = db
        .create_collection(
            "bob-priv",
            "/lib/bob",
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
    // Metadata-less book (empty title) in a nested path: the
    // fallback must be the basename, never the path.
    let nometa = db
        .insert_book("", "", None, None, None, None, None)
        .await
        .unwrap();
    db.insert_file(
        nometa.id,
        alice_coll.id,
        "deep/nested/no-metadata.epub",
        "deep/nested/no-metadata.epub",
        "epub",
        1,
        1,
        "fp-nometa",
        None,
    )
    .await
    .unwrap();
    // Shared book: one file per private collection. Filter-before-
    // lookup means each user must get their own file, not the
    // global first one.
    let both = db
        .insert_book("Both Worlds", "both worlds", None, None, None, None, None)
        .await
        .unwrap();
    db.insert_file(
        both.id,
        alice_coll.id,
        "both-a.epub",
        "both-a.epub",
        "epub",
        1,
        1,
        "fp-ba",
        None,
    )
    .await
    .unwrap();
    db.insert_file(
        both.id,
        bob_coll.id,
        "both-b.epub",
        "both-b.epub",
        "epub",
        1,
        1,
        "fp-bb",
        None,
    )
    .await
    .unwrap();
    let alice_zebra = db
        .insert_book("Zebra Tale", "zebra tale", None, None, None, None, None)
        .await
        .unwrap();
    db.insert_file(
        alice_zebra.id,
        alice_coll.id,
        "zebra-tale.epub",
        "zebra-tale.epub",
        "epub",
        1,
        1,
        "fp-zt",
        None,
    )
    .await
    .unwrap();
    let bob_zebra = db
        .insert_book("Bob Zebra", "bob zebra", None, None, None, None, None)
        .await
        .unwrap();
    db.insert_file(
        bob_zebra.id,
        bob_coll.id,
        "bob-zebra.epub",
        "bob-zebra.epub",
        "epub",
        1,
        1,
        "fp-bz2",
        None,
    )
    .await
    .unwrap();

    let (ah, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
    let alice_cookie = cookie_from(&ah);
    let (bh, _) = login_ok(app.clone(), "bob", "bob-password-123").await;
    let bob_cookie = cookie_from(&bh);
    (
        dir,
        app,
        alice_cookie,
        bob_cookie,
        nometa.uuid.clone(),
        both.uuid.clone(),
    )
}
