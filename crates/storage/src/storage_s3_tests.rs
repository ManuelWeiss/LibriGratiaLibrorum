//! S3 collection registration (ADR-0004 D3, Slice 1): schema,
//! validation, duplicate handling, and visibility. Zero S3 I/O by
//! design: every test here is a DB round-trip; no bucket is ever
//! contacted.

use crate::storage_tests::test_db;
use crate::{Db, StorageError, validate_s3_bucket, validate_s3_prefix};
use lgl_core::CollectionMode;

#[tokio::test]
async fn s3_collection_round_trips_through_db() {
    let (_dir, db) = test_db().await;
    let row = db
        .create_s3_collection(
            "s3-main",
            "my-bucket",
            "books/main",
            Some("us-east-1"),
            Some("https://s3.example.com"),
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    assert_eq!(row.name, "s3-main");
    assert_eq!(row.backend, "s3");
    assert_eq!(row.root_path, None, "root_path is NULL for s3 rows");
    assert_eq!(row.s3_bucket.as_deref(), Some("my-bucket"));
    assert_eq!(row.s3_prefix.as_deref(), Some("books/main"));
    assert_eq!(row.s3_region.as_deref(), Some("us-east-1"));
    assert_eq!(row.s3_endpoint.as_deref(), Some("https://s3.example.com"));
    assert_eq!(row.mode, "readonly");

    // Read back by name and id (SELECT * consumers) and by list.
    let by_name = db.get_collection_by_name("s3-main").await.unwrap();
    assert_eq!(by_name.s3_prefix.as_deref(), Some("books/main"));
    assert_eq!(by_name.root_path, None);
    let by_id = db.get_collection(row.id).await.unwrap();
    assert_eq!(by_id.s3_bucket.as_deref(), Some("my-bucket"));
    let list = db.list_collections().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].backend, "s3");

    // into_domain mirrors the row without panicking on NULL root_path.
    let domain = by_name.into_domain().unwrap();
    assert_eq!(domain.root_path, None);
    assert_eq!(domain.backend, "s3");
    assert_eq!(domain.s3_bucket.as_deref(), Some("my-bucket"));
    assert_eq!(domain.s3_prefix.as_deref(), Some("books/main"));

    // visible_collections (both arms) carry the backend + s3 fields.
    let admin_rows = db.visible_collections(0, true).await.unwrap();
    assert_eq!(admin_rows.len(), 1);
    assert_eq!(admin_rows[0].backend, "s3");
    assert_eq!(admin_rows[0].root_path, None);
    assert_eq!(admin_rows[0].s3_prefix.as_deref(), Some("books/main"));
    assert_eq!(admin_rows[0].level, "write");
    assert_eq!(admin_rows[0].book_count, 0);

    let user = db.create_user("bob", None, "h", "user").await.unwrap();
    db.grant_access(row.id, user.id, "read", None)
        .await
        .unwrap();
    let user_rows = db.visible_collections(user.id, false).await.unwrap();
    assert_eq!(user_rows.len(), 1);
    assert_eq!(user_rows[0].backend, "s3");
    assert_eq!(user_rows[0].root_path, None);
    assert_eq!(user_rows[0].level, "read");
    // No grant -> invisible for other users.
    let other = db.create_user("eve", None, "h", "user").await.unwrap();
    assert!(
        db.visible_collections(other.id, false)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn local_collections_map_identically_to_before() {
    let (_dir, db) = test_db().await;
    let row = db
        .create_collection(
            "local-lib",
            "/tmp/lib",
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    assert_eq!(row.backend, "local");
    assert_eq!(row.root_path.as_deref(), Some("/tmp/lib"));
    assert_eq!(row.s3_bucket, None);
    assert_eq!(row.s3_prefix, None);
    assert_eq!(row.s3_region, None);
    assert_eq!(row.s3_endpoint, None);
    let domain = row.into_domain().unwrap();
    assert_eq!(domain.root_path.as_deref(), Some("/tmp/lib"));
    assert_eq!(domain.backend, "local");
}

#[tokio::test]
async fn s3_duplicate_bucket_prefix_conflicts_but_variants_succeed() {
    let (_dir, db) = test_db().await;
    db.create_s3_collection(
        "one",
        "my-bucket",
        "books/main",
        None,
        None,
        CollectionMode::Readonly,
        false,
        None,
    )
    .await
    .unwrap();
    // Same bucket + same prefix -> Conflict (partial unique index),
    // the exact parallel of the existing name/root duplicates.
    assert!(matches!(
        db.create_s3_collection(
            "two",
            "my-bucket",
            "books/main",
            None,
            None,
            CollectionMode::Readonly,
            false,
            None,
        )
        .await,
        Err(StorageError::Conflict(_))
    ));
    assert!(
        db.s3_bucket_prefix_in_use("my-bucket", "books/main")
            .await
            .unwrap()
    );
    assert!(
        !db.s3_bucket_prefix_in_use("my-bucket", "books/other")
            .await
            .unwrap()
    );
    // Same bucket, different prefix succeeds; same prefix, different
    // bucket succeeds; the pair only collides jointly.
    db.create_s3_collection(
        "three",
        "my-bucket",
        "books/other",
        None,
        None,
        CollectionMode::Readonly,
        false,
        None,
    )
    .await
    .unwrap();
    db.create_s3_collection(
        "four",
        "other-bucket",
        "books/main",
        None,
        None,
        CollectionMode::Readonly,
        false,
        None,
    )
    .await
    .unwrap();
    // Duplicate name still conflicts.
    assert!(matches!(
        db.create_s3_collection(
            "one",
            "fresh-bucket",
            "fresh-prefix",
            None,
            None,
            CollectionMode::Readonly,
            false,
            None,
        )
        .await,
        Err(StorageError::Conflict(_))
    ));
    assert_eq!(db.list_collections().await.unwrap().len(), 3);
}

#[tokio::test]
async fn s3_validation_rejects_bad_bucket_prefix_region_endpoint() {
    let (_dir, db) = test_db().await;
    let bad_bucket = async |b: &str| {
        db.create_s3_collection(
            "x",
            b,
            "books/main",
            None,
            None,
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
    };
    for bad in ["", "   ", "a/b", "a\\b", "has space", "a\u{0}b"] {
        assert!(
            matches!(bad_bucket(bad).await, Err(StorageError::InvalidInput(_))),
            "bucket {bad:?} must be InvalidInput"
        );
    }
    let bad_prefix = async |p: &str| {
        db.create_s3_collection(
            "x",
            "my-bucket",
            p,
            None,
            None,
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
    };
    for bad in [
        "",
        "/abs",
        "a/",
        "a//b",
        "a/../b",
        "../b",
        "a/./b",
        ".",
        "..",
        "a\\b",
        "has\u{0}nul",
    ] {
        assert!(
            matches!(bad_prefix(bad).await, Err(StorageError::InvalidInput(_))),
            "prefix {bad:?} must be InvalidInput"
        );
    }
    // Bad region / endpoint (verbatim invalid, never contacted).
    assert!(matches!(
        db.create_s3_collection(
            "x",
            "my-bucket",
            "books/main",
            Some(""),
            None,
            CollectionMode::Readonly,
            false,
            None,
        )
        .await,
        Err(StorageError::InvalidInput(_))
    ));
    assert!(matches!(
        db.create_s3_collection(
            "x",
            "my-bucket",
            "books/main",
            Some("bad region"),
            None,
            CollectionMode::Readonly,
            false,
            None,
        )
        .await,
        Err(StorageError::InvalidInput(_))
    ));
    for bad_ep in [
        "ftp://host",
        "host",
        "http://",
        "http://has space",
        "https://host\\path",
    ] {
        assert!(
            matches!(
                db.create_s3_collection(
                    "x",
                    "my-bucket",
                    "books/main",
                    None,
                    Some(bad_ep),
                    CollectionMode::Readonly,
                    false,
                    None,
                )
                .await,
                Err(StorageError::InvalidInput(_))
            ),
            "endpoint {bad_ep:?} must be InvalidInput"
        );
    }
    // A valid R2-shaped pair passes.
    let ok = db
        .create_s3_collection(
            "r2-lib",
            "r2-bucket",
            "lib",
            Some("auto"),
            Some("https://abc.r2.cloudflarestorage.com"),
            CollectionMode::Managed,
            false,
            None,
        )
        .await
        .unwrap();
    assert_eq!(ok.s3_region.as_deref(), Some("auto"));
    assert_eq!(
        ok.s3_endpoint.as_deref(),
        Some("https://abc.r2.cloudflarestorage.com")
    );
}

#[test]
fn bucket_prefix_validators_normalize_and_agree() {
    // Trimmed storage for bucket, verbatim storage for prefix.
    assert_eq!(validate_s3_bucket("  my-bucket ").unwrap(), "my-bucket");
    assert!(validate_s3_bucket("  ").is_err());
    assert!(validate_s3_prefix("books/main").is_ok());
    assert!(validate_s3_prefix("books/main/sub").is_ok());
    assert!(validate_s3_prefix("a").is_ok());
    assert!(
        validate_s3_prefix(" books/main ").is_ok(),
        "prefix is verbatim"
    );
    assert!(validate_s3_prefix("").is_err());
    assert!(validate_s3_prefix("books//main").is_err());
    assert!(validate_s3_prefix("books\\main").is_err());
}

#[tokio::test]
async fn migration_0012_applies_cleanly_onto_a_through_0011_database() {
    // Prove the rebuild preserves local rows + their FK children and
    // the s3 constraints, by running 0001..0011, inserting a local
    // collection with dependents, then running 0012.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("upgrade.sqlite");
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .foreign_keys(true)
        .busy_timeout(std::time::Duration::from_secs(5));
    let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
    sqlx::migrate!("./migrations")
        .run_to(11, &pool)
        .await
        .unwrap();
    // Old-schema local insert (no backend/s3 columns exist yet).
    sqlx::query(
        "INSERT INTO collections (uuid, name, root_path, mode, follow_symlinks, owner_user_id)
         VALUES ('00000000-0000-7000-8000-000000000001', 'legacy', '/srv/lib', 'readonly', 0, NULL)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let coll_id: i64 = sqlx::query_scalar("SELECT id FROM collections WHERE name = 'legacy'")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO books (uuid, title, title_sort) VALUES ('00000000-0000-7000-8000-000000000002', 'T', 't')")
        .execute(&pool)
        .await
        .unwrap();
    let book_id: i64 = sqlx::query_scalar("SELECT id FROM books")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO book_files (uuid, book_id, collection_id, rel_path_raw, rel_path_norm, format, size, mtime_ns, fingerprint)
         VALUES ('00000000-0000-7000-8000-000000000003', ?, ?, 'a.epub', 'a.epub', 'epub', 10, 1, 'fp')",
    )
    .bind(book_id)
    .bind(coll_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO scanner_state (collection_id, generation) VALUES (?, 3)")
        .bind(coll_id)
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    // Open through Db::open: this runs 0012's rebuild.
    let db = Db::open(&path).await.unwrap();
    let row = db.get_collection_by_name("legacy").await.unwrap();
    assert_eq!(row.backend, "local");
    assert_eq!(row.root_path.as_deref(), Some("/srv/lib"));
    // FK children survived the rebuild (DROP did not cascade).
    let files: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_files WHERE collection_id = ?")
        .bind(coll_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(files, 1);
    let generation: i64 =
        sqlx::query_scalar("SELECT generation FROM scanner_state WHERE collection_id = ?")
            .bind(coll_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(generation, 3);
    let violations: i64 =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM pragma_foreign_key_check")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(
        violations, 0,
        "foreign_key_check must be clean after rebuild"
    );

    // The new constraints hold on the upgraded DB.
    let dup_s3: Result<(), _> = sqlx::query(
        "INSERT INTO collections (uuid, name, root_path, mode, backend, s3_bucket, s3_prefix)
         VALUES ('00000000-0000-7000-8000-000000000010', 's3a', NULL, 'readonly', 's3', 'b', 'p')",
    )
    .execute(db.pool())
    .await
    .map(|_| ());
    // First s3 insert succeeds; the duplicate (bucket, prefix) fails.
    dup_s3.unwrap();
    assert!(
        sqlx::query(
            "INSERT INTO collections (uuid, name, root_path, mode, backend, s3_bucket, s3_prefix)
             VALUES ('00000000-0000-7000-8000-000000000011', 's3b', NULL, 'readonly', 's3', 'b', 'p')",
        )
        .execute(db.pool())
        .await
        .is_err(),
        "duplicate (bucket, prefix) must fail the partial unique index"
    );
    // A second NULL root_path is fine (different bucket/prefix).
    sqlx::query(
        "INSERT INTO collections (uuid, name, root_path, mode, backend, s3_bucket, s3_prefix)
         VALUES ('00000000-0000-7000-8000-000000000012', 's3c', NULL, 'readonly', 's3', 'b', 'q')",
    )
    .execute(db.pool())
    .await
    .unwrap();
    // Cross-column CHECKs: local with NULL root, s3 with root set,
    // and a bogus backend all fail.
    assert!(
        sqlx::query(
            "INSERT INTO collections (uuid, name, root_path, mode, backend)
         VALUES ('00000000-0000-7000-8000-000000000013', 'bad1', NULL, 'readonly', 'local')",
        )
        .execute(db.pool())
        .await
        .is_err()
    );
    assert!(sqlx::query(
        "INSERT INTO collections (uuid, name, root_path, mode, backend, s3_bucket, s3_prefix)
         VALUES ('00000000-0000-7000-8000-000000000014', 'bad2', '/x', 'readonly', 's3', 'b2', 'p2')",
    )
    .execute(db.pool())
    .await
    .is_err());
    assert!(
        sqlx::query(
            "INSERT INTO collections (uuid, name, root_path, mode, backend)
         VALUES ('00000000-0000-7000-8000-000000000015', 'bad3', '/y', 'readonly', 'bogus')",
        )
        .execute(db.pool())
        .await
        .is_err()
    );
    assert_eq!(db.integrity_check().await.unwrap(), "ok");
}
