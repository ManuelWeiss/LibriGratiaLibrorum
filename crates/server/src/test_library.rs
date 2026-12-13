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

/// The reference-transfer fixture: two collections with overlapping
/// (nested) roots. Destination `dst` lives under source `src`, so a
/// file at `<src>/dst/<name>` is verifiably present under both roots.
/// Alice writes both collections (transfer happy path); bob reads
/// `dst` only (destination-visible-without-write probe + source-
/// unreadable probe via a book visible through its destination file).
pub(crate) struct MoveFixture {
    pub(crate) _dir: tempfile::TempDir,
    pub(crate) db: lgl_storage::Db,
    pub(crate) app: Router,
    pub(crate) alice_cookie: String,
    pub(crate) bob_cookie: String,
    pub(crate) dst_root: std::path::PathBuf,
    pub(crate) src_coll_id: i64,
    pub(crate) dst_coll_id: i64,
    pub(crate) mover_uuid: String,
    pub(crate) mover_book_id: i64,
    pub(crate) mover_file_id: i64,
    pub(crate) joiner_uuid: String,
    pub(crate) dst_twin_uuid: String,
    /// The Mover book's (unique) content hash.
    pub(crate) mover_hash: String,
    /// The Joiner + Dst Twin shared content hash.
    pub(crate) twin_hash: String,
}

pub(crate) async fn move_fixture() -> MoveFixture {
    use crate::test_build::epub_bytes;
    let (dir, db, app) = db_app(true).await;
    let (alice, bob, _admin) = seed_library_users(&db).await;
    let src_root = dir.path().join("src-lib");
    let dst_root = src_root.join("dst-lib");
    std::fs::create_dir_all(&dst_root).unwrap();
    let src_coll = db
        .create_collection(
            "src",
            src_root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    let dst_coll = db
        .create_collection(
            "dst",
            dst_root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(src_coll.id, alice.id, "write", Some("test"))
        .await
        .unwrap();
    db.grant_access(dst_coll.id, alice.id, "write", Some("test"))
        .await
        .unwrap();
    db.grant_access(dst_coll.id, bob.id, "read", Some("test"))
        .await
        .unwrap();
    // Mover bytes are hash-unique (plain reassign); Joiner + Dst Twin
    // share theirs (join case).
    let bytes = epub_bytes();
    let hash = blake3::hash(&bytes).to_hex().to_string();
    let mut joiner_bytes = bytes.clone();
    joiner_bytes.extend_from_slice(b"joiner");
    let shared_hash = blake3::hash(&joiner_bytes).to_hex().to_string();

    async fn add(
        db: &lgl_storage::Db,
        title: &str,
        coll_id: i64,
        rel: &str,
        bytes: &[u8],
        hash: &str,
    ) -> (lgl_storage::BookRow, lgl_storage::BookFileRow) {
        let book = db
            .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
            .await
            .unwrap();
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
                Some(hash),
            )
            .await
            .unwrap();
        (book, file)
    }

    // Mover: one present file in src whose bytes also sit under dst.
    let (mover, mover_file) = add(
        &db,
        "Mover",
        src_coll.id,
        "dst-lib/mover.epub",
        &bytes,
        &hash,
    )
    .await;
    // Joiner: same shared bytes (own book in src).
    let (joiner, _joiner_file) = add(
        &db,
        "Joiner",
        src_coll.id,
        "dst-lib/joiner.epub",
        &joiner_bytes,
        &shared_hash,
    )
    .await;
    // Dst twin: destination book already tracking identical bytes.
    let (dst_twin, _) = add(
        &db,
        "Dst Twin",
        dst_coll.id,
        "twin.epub",
        &joiner_bytes,
        &shared_hash,
    )
    .await;
    std::fs::write(dst_root.join("mover.epub"), &bytes).unwrap();
    std::fs::write(dst_root.join("joiner.epub"), &joiner_bytes).unwrap();
    std::fs::write(dst_root.join("twin.epub"), &joiner_bytes).unwrap();

    let (alice_cookie, bob_cookie) = alice_bob_cookies(app.clone()).await;
    MoveFixture {
        _dir: dir,
        db,
        app,
        alice_cookie,
        bob_cookie,
        dst_root,
        src_coll_id: src_coll.id,
        dst_coll_id: dst_coll.id,
        mover_uuid: mover.uuid,
        mover_book_id: mover.id,
        mover_file_id: mover_file.id,
        joiner_uuid: joiner.uuid,
        dst_twin_uuid: dst_twin.uuid,
        mover_hash: hash,
        twin_hash: shared_hash,
    }
}

/// The physical/copy fixture: two disjoint managed collections
/// (`src-phys`, `dst-phys`) with real bytes on disk, plus a readonly
/// source (`ro-src`) and a readonly destination (`ro-dst`) for the
/// placement probes. Books:
/// - Mover (`sub/mover.epub`): unique bytes — happy paths.
/// - Joiner + Dst Twin: identical bytes, different paths — the
///   exact-hash join case.
/// - Alias (`alias.epub`) + dst Alias Twin (same path, same bytes).
///
/// Alice writes both managed collections; bob reads `dst-phys`.
pub(crate) struct PhysicalFixture {
    pub(crate) _dir: tempfile::TempDir,
    pub(crate) db: lgl_storage::Db,
    pub(crate) app: Router,
    pub(crate) alice_cookie: String,
    pub(crate) src_root: std::path::PathBuf,
    pub(crate) dst_root: std::path::PathBuf,
    pub(crate) src_coll_id: i64,
    pub(crate) dst_coll_id: i64,
    pub(crate) mover_uuid: String,
    pub(crate) mover_book_id: i64,
    pub(crate) mover_file_id: i64,
    pub(crate) mover_hash: String,
    pub(crate) mover_bytes: Vec<u8>,
    pub(crate) joiner_uuid: String,
    pub(crate) dst_twin_uuid: String,
    pub(crate) alias_uuid: String,
    pub(crate) alias_twin_uuid: String,
    pub(crate) ro_uuid: String,
}

pub(crate) async fn physical_fixture() -> PhysicalFixture {
    use crate::test_build::epub_bytes;
    let (dir, db, app) = db_app(true).await;
    let (alice, bob, _admin) = seed_library_users(&db).await;
    let src_root = dir.path().join("src-lib");
    let dst_root = dir.path().join("dst-lib");
    let ro_src_root = dir.path().join("ro-src-lib");
    let ro_dst_root = dir.path().join("ro-dst-lib");
    std::fs::create_dir_all(src_root.join("sub")).unwrap();
    std::fs::create_dir_all(ro_src_root.join("sub")).unwrap();
    std::fs::create_dir_all(&dst_root).unwrap();
    std::fs::create_dir_all(&ro_dst_root).unwrap();
    async fn coll(
        db: &lgl_storage::Db,
        name: &str,
        root: &std::path::Path,
        mode: CollectionMode,
        alice: &lgl_storage::UserRow,
    ) -> lgl_storage::CollectionRow {
        let c = db
            .create_collection(name, root.to_str().unwrap(), mode, false, None)
            .await
            .unwrap();
        db.grant_access(c.id, alice.id, "write", Some("test"))
            .await
            .unwrap();
        c
    }
    let src_coll = coll(&db, "src-phys", &src_root, CollectionMode::Managed, &alice).await;
    let dst_coll = coll(&db, "dst-phys", &dst_root, CollectionMode::Managed, &alice).await;
    let ro_src = coll(
        &db,
        "ro-src",
        &ro_src_root,
        CollectionMode::Readonly,
        &alice,
    )
    .await;
    let _ro_dst = coll(
        &db,
        "ro-dst",
        &ro_dst_root,
        CollectionMode::Readonly,
        &alice,
    )
    .await;
    db.grant_access(dst_coll.id, bob.id, "read", Some("test"))
        .await
        .unwrap();

    let bytes = epub_bytes();
    let hash = blake3::hash(&bytes).to_hex().to_string();
    let mut twin_bytes = bytes.clone();
    twin_bytes.extend_from_slice(b"twin");
    let twin_hash = blake3::hash(&twin_bytes).to_hex().to_string();
    let mut alias_bytes = bytes.clone();
    alias_bytes.extend_from_slice(b"alias");
    let alias_hash = blake3::hash(&alias_bytes).to_hex().to_string();

    async fn add(
        db: &lgl_storage::Db,
        title: &str,
        coll_id: i64,
        rel: &str,
        bytes: &[u8],
        hash: &str,
    ) -> (lgl_storage::BookRow, lgl_storage::BookFileRow) {
        let book = db
            .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
            .await
            .unwrap();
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
                Some(hash),
            )
            .await
            .unwrap();
        (book, file)
    }

    let (mover, mover_file) = add(&db, "Mover", src_coll.id, "sub/mover.epub", &bytes, &hash).await;
    let (joiner, _) = add(
        &db,
        "Joiner",
        src_coll.id,
        "joiner.epub",
        &twin_bytes,
        &twin_hash,
    )
    .await;
    let (dst_twin, _) = add(
        &db,
        "Dst Twin",
        dst_coll.id,
        "twin.epub",
        &twin_bytes,
        &twin_hash,
    )
    .await;
    let (alias, _) = add(
        &db,
        "Alias",
        src_coll.id,
        "alias.epub",
        &alias_bytes,
        &alias_hash,
    )
    .await;
    let (alias_twin, _) = add(
        &db,
        "Alias Twin",
        dst_coll.id,
        "alias.epub",
        &alias_bytes,
        &alias_hash,
    )
    .await;
    let (ro, _) = add(&db, "Ro Mover", ro_src.id, "sub/mover.epub", &bytes, &hash).await;

    std::fs::write(ro_src_root.join("sub/mover.epub"), &bytes).unwrap();
    std::fs::write(src_root.join("sub/mover.epub"), &bytes).unwrap();
    std::fs::write(src_root.join("joiner.epub"), &twin_bytes).unwrap();
    std::fs::write(src_root.join("alias.epub"), &alias_bytes).unwrap();
    std::fs::write(dst_root.join("twin.epub"), &twin_bytes).unwrap();
    std::fs::write(dst_root.join("alias.epub"), &alias_bytes).unwrap();

    let (alice_cookie, _bob_cookie) = alice_bob_cookies(app.clone()).await;
    PhysicalFixture {
        _dir: dir,
        db,
        app,
        alice_cookie,
        src_root,
        dst_root,
        src_coll_id: src_coll.id,
        dst_coll_id: dst_coll.id,
        mover_uuid: mover.uuid,
        mover_book_id: mover.id,
        mover_file_id: mover_file.id,
        mover_hash: hash,
        mover_bytes: bytes,
        joiner_uuid: joiner.uuid,
        dst_twin_uuid: dst_twin.uuid,
        alias_uuid: alias.uuid,
        alias_twin_uuid: alias_twin.uuid,
        ro_uuid: ro.uuid,
    }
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
