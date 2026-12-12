//! CLI tests: search, watch, expiry, calibre import.

use crate::cli_test_support::test_db;
use crate::cmd_helpers::{calibre_import, search_cmd};
use crate::watch::watch_cmd;
use lgl_core::CollectionMode;

#[tokio::test]
async fn search_roundtrip() {
    let (_dir, db, data_dir) = test_db().await;
    let (_root, coll) = setup_lib_collection(&db, &data_dir).await;
    let book = db
        .insert_book("Zebra Tales", "zebra tales", None, None, None, None, None)
        .await
        .unwrap();
    db.insert_file(
        book.id, coll.id, "a.epub", "a.epub", "epub", 1, 1, "fp", None,
    )
    .await
    .unwrap();
    db.reindex_fts().await.unwrap();
    let hits = search_cmd(&db, &data_dir, "Zebra", &[], 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].book_id, book.id);
    let hits2 = search_cmd(&db, &data_dir, "Zebra", &["main".to_string()], 10)
        .await
        .unwrap();
    assert_eq!(hits2.len(), 1);
    assert!(
        search_cmd(&db, &data_dir, "Zebra", &["nope".to_string()], 10)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn watch_cmd_validates_bounds() {
    let (_dir, db, data_dir) = test_db().await;
    assert!(watch_cmd(&db, &data_dir, "main", 0, None).await.is_err());
    assert!(watch_cmd(&db, &data_dir, "main", 301, None).await.is_err());
    assert!(
        watch_cmd(&db, &data_dir, "main", 5, Some(169))
            .await
            .is_err()
    );
    // Valid bounds reach run(), which fails fast on the unknown
    // collection instead of blocking on a signal.
    assert!(watch_cmd(&db, &data_dir, "ghost", 5, None).await.is_err());
}

#[test]
fn expiry_after_days_is_future() {
    let e = lgl_auth::expiry_after_days(7);
    assert_eq!(e.len(), 19);
    let e_now = lgl_auth::expiry_after_days(0);
    assert_eq!(e_now.len(), 19);
    assert!(e > e_now);
}

#[tokio::test]
async fn calibre_import_dry_run_then_real() {
    use sqlx::SqlitePool;
    use sqlx::sqlite::SqliteConnectOptions;
    let (_dir, db, data_dir) = test_db().await;
    let (_root, coll) = setup_lib_collection(&db, &data_dir).await;
    let book = db
        .insert_book("", "", None, None, None, None, None)
        .await
        .unwrap();
    db.insert_file(
        book.id,
        coll.id,
        "Author/Title (1)/book.epub",
        "Author/Title (1)/book.epub",
        "epub",
        1,
        1,
        "fp",
        None,
    )
    .await
    .unwrap();
    let calibre = data_dir.join("metadata.db");
    {
        let opts = SqliteConnectOptions::new()
            .filename(&calibre)
            .create_if_missing(true);
        let pool = SqlitePool::connect_with(opts).await.unwrap();
        for ddl in [
            "CREATE TABLE books (id INTEGER PRIMARY KEY, title TEXT, sort TEXT, pubdate TEXT, series_index REAL, path TEXT, languages TEXT, rating INTEGER, metadata_locked_json TEXT)",
            "CREATE TABLE authors (id INTEGER PRIMARY KEY, name TEXT, sort TEXT)",
            "CREATE TABLE books_authors_link (id INTEGER PRIMARY KEY, book INTEGER, author INTEGER)",
            "CREATE TABLE tags (id INTEGER PRIMARY KEY, name TEXT, sort TEXT)",
            "CREATE TABLE books_tags_link (id INTEGER PRIMARY KEY, book INTEGER, tag INTEGER)",
            "CREATE TABLE series (id INTEGER PRIMARY KEY, name TEXT, sort TEXT)",
            "CREATE TABLE books_series_link (id INTEGER PRIMARY KEY, book INTEGER, series INTEGER)",
            "CREATE TABLE publishers (id INTEGER PRIMARY KEY, name TEXT, sort TEXT)",
            "CREATE TABLE books_publishers_link (id INTEGER PRIMARY KEY, book INTEGER, publisher INTEGER)",
            "CREATE TABLE identifiers (id INTEGER PRIMARY KEY, book INTEGER, type TEXT, val TEXT)",
            "CREATE TABLE comments (id INTEGER PRIMARY KEY, book INTEGER, text TEXT)",
            "CREATE TABLE custom_columns (id INTEGER PRIMARY KEY, num INTEGER, name TEXT, label TEXT, datatype TEXT, is_multiple INTEGER)",
            "CREATE TABLE custom_column_1 (id INTEGER PRIMARY KEY, book INTEGER, val TEXT)",
        ] {
            sqlx::query(ddl).execute(&pool).await.unwrap();
        }
        sqlx::query("INSERT INTO books (id, title, sort, path, languages, rating, metadata_locked_json) VALUES (1, 'T', 't', 'Author/Title (1)', 'en', 8, '{}')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO authors (id, name, sort) VALUES (1, 'A', 'A')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO books_authors_link (book, author) VALUES (1, 1)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO custom_columns (num, name, label, datatype, is_multiple) VALUES (1, 'Notes', 'notes', 'text', 0)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO custom_column_1 (book, val) VALUES (1, 'v')")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }
    let dry = calibre_import(&db, &data_dir, "main", &calibre, true)
        .await
        .unwrap();
    assert_eq!(dry.books_matched, 1);
    assert_eq!(db.get_book(book.id).await.unwrap().title, "");
    let real = calibre_import(&db, &data_dir, "main", &calibre, false)
        .await
        .unwrap();
    assert_eq!(real.books_matched, 1);
    assert_eq!(db.get_book(book.id).await.unwrap().title, "T");
    assert!(
        calibre_import(&db, &data_dir, "nope", &calibre, false)
            .await
            .is_err()
    );
}

async fn setup_lib_collection(
    db: &lgl_storage::Db,
    data_dir: &std::path::Path,
) -> (std::path::PathBuf, lgl_storage::CollectionRow) {
    let root = data_dir.join("lib");
    std::fs::create_dir_all(&root).unwrap();
    let coll = db
        .create_collection(
            "main",
            root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    (root, coll)
}
