//! The [`matrix_fixture`] builder (search/shelves/edit/merge matrix).

use axum::Router;
use lgl_core::CollectionMode;

use crate::test_support::{cookie_from, db_app, login_ok, seed_user};

pub(crate) struct MatrixFixture {
    pub(crate) _dir: tempfile::TempDir,
    pub(crate) db: lgl_storage::Db,
    pub(crate) app: Router,
    pub(crate) alice_cookie: String,
    pub(crate) bob_cookie: String,
    pub(crate) alice_zebra_uuid: String,
    pub(crate) alice_second_uuid: String,
    pub(crate) alice_second_id: i64,
    pub(crate) bob_zebra_uuid: String,
    pub(crate) bob_zebra_id: i64,
    pub(crate) alice_coll_id: i64,
}

pub(crate) async fn matrix_fixture() -> MatrixFixture {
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
    // Alice may write her collection; bob only reads his.
    db.grant_access(alice_coll.id, alice.id, "write", Some("test"))
        .await
        .unwrap();
    db.grant_access(bob_coll.id, bob.id, "read", Some("test"))
        .await
        .unwrap();
    let zed = db.ensure_author("Zed Author").await.unwrap();

    async fn add(
        db: &lgl_storage::Db,
        title: &str,
        coll_id: i64,
        author_id: Option<i64>,
        fingerprint: &str,
        hash: Option<&str>,
    ) -> (lgl_storage::BookRow, lgl_storage::BookFileRow) {
        let book = db
            .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
            .await
            .unwrap();
        if let Some(a) = author_id {
            db.link_author(book.id, a, 0).await.unwrap();
        }
        let raw = format!("{}.epub", book.uuid);
        let file = db
            .insert_file(
                book.id,
                coll_id,
                &raw,
                &raw,
                "epub",
                10,
                1,
                fingerprint,
                hash,
            )
            .await
            .unwrap();
        (book, file)
    }

    let (alice_zebra, _f) = add(
        &db,
        "Alice Zebra",
        alice_coll.id,
        Some(zed),
        "fp-az",
        Some("hash-az"),
    )
    .await;
    let (alice_second, _f) = add(
        &db,
        "Alice Second",
        alice_coll.id,
        Some(zed),
        "fp-as",
        Some("hash-as"),
    )
    .await;
    let (bob_zebra, _f) = add(
        &db,
        "Bob Zebra",
        bob_coll.id,
        Some(zed),
        "fp-bz",
        Some("hash-bz"),
    )
    .await;
    // Missing files (sole file of each book).
    let (alice_missing, f) = add(&db, "Alice Missing", alice_coll.id, None, "fp-am", None).await;
    let _ = alice_missing;
    db.mark_missing(&[f.id]).await.unwrap();
    let (bob_missing, f) = add(&db, "Bob Missing", bob_coll.id, None, "fp-bm", None).await;
    let _ = bob_missing;
    db.mark_missing(&[f.id]).await.unwrap();
    // Duplicate groups wholly inside one collection each.
    add(
        &db,
        "Alice Dup One",
        alice_coll.id,
        None,
        "fp-ad1",
        Some("hash-alice-dup"),
    )
    .await;
    add(
        &db,
        "Alice Dup Two",
        alice_coll.id,
        None,
        "fp-ad2",
        Some("hash-alice-dup"),
    )
    .await;
    add(
        &db,
        "Bob Dup One",
        bob_coll.id,
        None,
        "fp-bd1",
        Some("hash-bob-dup"),
    )
    .await;
    add(
        &db,
        "Bob Dup Two",
        bob_coll.id,
        None,
        "fp-bd2",
        Some("hash-bob-dup"),
    )
    .await;
    // A cross-collection duplicate pair: neither side may see it.
    add(
        &db,
        "Alice Cross",
        alice_coll.id,
        None,
        "fp-ac",
        Some("hash-cross-dup"),
    )
    .await;
    add(
        &db,
        "Bob Cross",
        bob_coll.id,
        None,
        "fp-bc",
        Some("hash-cross-dup"),
    )
    .await;

    let (ah, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
    let alice_cookie = cookie_from(&ah);
    let (bh, _) = login_ok(app.clone(), "bob", "bob-password-123").await;
    let bob_cookie = cookie_from(&bh);
    MatrixFixture {
        _dir: dir,
        db,
        app,
        alice_cookie,
        bob_cookie,
        alice_zebra_uuid: alice_zebra.uuid,
        alice_second_uuid: alice_second.uuid,
        alice_second_id: alice_second.id,
        bob_zebra_uuid: bob_zebra.uuid,
        bob_zebra_id: bob_zebra.id,
        alice_coll_id: alice_coll.id,
    }
}
