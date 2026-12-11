//! The [`library_fixture`] builder + the filename-fallback fixture.

use axum::Router;
use lgl_core::CollectionMode;

use crate::test_support::{cookie_from, db_app, login_ok, seed_user};

/// Seed the alice/bob/admin users every two-user fixture wants.
pub(crate) async fn seed_library_users(
    db: &lgl_storage::Db,
) -> (
    lgl_storage::UserRow,
    lgl_storage::UserRow,
    lgl_storage::UserRow,
) {
    let alice = seed_user(db, "alice", "alice-password-123", "user").await;
    let bob = seed_user(db, "bob", "bob-password-123", "user").await;
    let admin = seed_user(db, "admin", "admin-password-123", "admin").await;
    (alice, bob, admin)
}

/// Create the two private collections and grant access (levels and
/// roots are fixture-specific: on-disk vs fake, write vs read).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn two_private_collections(
    db: &lgl_storage::Db,
    alice: &lgl_storage::UserRow,
    bob: &lgl_storage::UserRow,
    alice_root: &str,
    bob_root: &str,
    alice_level: &str,
    bob_level: &str,
) -> (lgl_storage::CollectionRow, lgl_storage::CollectionRow) {
    let alice_coll = db
        .create_collection(
            "alice-priv",
            alice_root,
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    let bob_coll = db
        .create_collection("bob-priv", bob_root, CollectionMode::Readonly, false, None)
        .await
        .unwrap();
    db.grant_access(alice_coll.id, alice.id, alice_level, Some("test"))
        .await
        .unwrap();
    db.grant_access(bob_coll.id, bob.id, bob_level, Some("test"))
        .await
        .unwrap();
    (alice_coll, bob_coll)
}

/// Log in as alice + bob and return their session cookies.
pub(crate) async fn alice_bob_cookies(app: Router) -> (String, String) {
    let (ah, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
    let alice_cookie = cookie_from(&ah);
    let (bh, _) = login_ok(app.clone(), "bob", "bob-password-123").await;
    let bob_cookie = cookie_from(&bh);
    (alice_cookie, bob_cookie)
}

pub(crate) async fn library_fixture() -> (tempfile::TempDir, lgl_storage::Db, Router) {
    let (dir, db, app) = db_app(true).await;
    let (alice, bob, admin) = seed_library_users(&db).await;
    let (alice_coll, bob_coll) =
        two_private_collections(&db, &alice, &bob, "/lib/alice", "/lib/bob", "read", "read").await;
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
    let (alice, bob, _admin) = seed_library_users(&db).await;
    let (alice_coll, bob_coll) =
        two_private_collections(&db, &alice, &bob, "/lib/alice", "/lib/bob", "read", "read").await;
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

    let (alice_cookie, bob_cookie) = alice_bob_cookies(app.clone()).await;
    (
        dir,
        app,
        alice_cookie,
        bob_cookie,
        nometa.uuid.clone(),
        both.uuid.clone(),
    )
}
