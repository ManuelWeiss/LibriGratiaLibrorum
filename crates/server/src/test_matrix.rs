//! The [`matrix_fixture`] builder (search/shelves/edit/merge matrix).

use axum::Router;

use crate::test_library::{alice_bob_cookies, seed_library_users, two_private_collections};
use crate::test_support::db_app;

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
    let (alice, bob, _admin) = seed_library_users(&db).await;
    // Alice may write her collection; bob only reads his.
    let (alice_coll, bob_coll) =
        two_private_collections(&db, &alice, &bob, "/lib/alice", "/lib/bob", "write", "read").await;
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

    let (alice_cookie, bob_cookie) = alice_bob_cookies(app.clone()).await;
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
