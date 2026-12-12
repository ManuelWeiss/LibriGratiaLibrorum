use super::calibre_tests::{
    book_id_by_stem, make_calibre_db, scan_and_clear, seed_two_books, test_opts, test_setup,
    write_epub,
};
use super::*;
use lgl_scanner::scan_collection;

#[tokio::test]
async fn import_fills_empty_fields() {
    let (_d, db, root, cache) = test_setup().await;
    seed_two_books(&root);
    scan_and_clear(&db, &root, &cache).await;
    let calibre = _d.path().join("metadata.db");
    make_calibre_db(&calibre, "Dune", "Dune Saga").await;
    let before = std::fs::read(&calibre).unwrap();
    let rep = import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
        .await
        .unwrap();
    assert_eq!(rep.books_seen, 2);
    assert_eq!(rep.books_matched, 2);
    assert_eq!(rep.books_skipped, 0);
    assert!(rep.fields_filled > 5, "fields_filled={}", rep.fields_filled);
    let dune = db
        .get_book(book_id_by_stem(&db, "Herbert, Frank/Dune (1)/book1.epub").await)
        .await
        .unwrap();
    assert_eq!(dune.title, "Dune");
    assert_eq!(dune.title_sort, "dune");
    assert_eq!(dune.series_index, Some(1.0));
    assert_eq!(dune.pubdate.as_deref(), Some("1965-08-01"));
    assert_eq!(dune.language.as_deref(), Some("en"));
    assert_eq!(dune.description.as_deref(), Some("<p>Desert planet.</p>"));
    assert_eq!(dune.source_rating, Some(4));
    assert!(dune.series_id.is_some());
    assert!(dune.publisher_id.is_some());
    let authors = db.count_book_authors(dune.id).await.unwrap();
    assert_eq!(authors, 1);
    let tags = db.count_book_tags(dune.id).await.unwrap();
    assert_eq!(tags, 1);
    assert!(
        db.identifier_exists(dune.id, "isbn", "9780441007318")
            .await
            .unwrap()
    );
    let values = db.list_field_values(dune.id).await.unwrap();
    assert!(
        values
            .iter()
            .any(|v| v.field_key == "calibre:notes" && v.value_json == "\"shelf A\""),
        "{values:?}"
    );
    let found = db.list_field_values(dune.id).await.unwrap();
    assert!(!found.is_empty());
    let idbons = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM field_definitions WHERE key = 'calibre:notes' AND type = 'text' AND owner = 'calibre'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(idbons, 1);
    let outbox = db.outbox_claim(100, 60, "w").await.unwrap();
    assert!(outbox.iter().any(|r| r.topic == "calibre.imported"));
    assert_eq!(
        std::fs::read(&calibre).unwrap(),
        before,
        "read-only violated"
    );
}

#[tokio::test]
async fn empty_only_respected_on_rerun() {
    let (_d, db, root, cache) = test_setup().await;
    seed_two_books(&root);
    scan_and_clear(&db, &root, &cache).await;
    let calibre = _d.path().join("metadata.db");
    make_calibre_db(&calibre, "Dune", "Dune Saga").await;
    import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
        .await
        .unwrap();
    let dune_id = book_id_by_stem(&db, "Herbert, Frank/Dune (1)/book1.epub").await;
    let before = db.get_book(dune_id).await.unwrap();
    // Change Calibre data and rerun: nothing already filled may change.
    {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&calibre)
            .create_if_missing(false);
        let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
        sqlx::query("UPDATE books SET title = 'Dune (Changed)' WHERE id = 1")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE books SET rating = 2 WHERE id = 1")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE custom_column_1 SET val = 'shelf B' WHERE book = 1")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }
    let rep2 = import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
        .await
        .unwrap();
    assert_eq!(rep2.fields_filled, 0);
    let after = db.get_book(dune_id).await.unwrap();
    assert_eq!(after.title, before.title);
    assert_eq!(after.source_rating, before.source_rating);
    assert_eq!(db.count_book_authors(dune_id).await.unwrap(), 1);
    assert_eq!(db.count_book_tags(dune_id).await.unwrap(), 1);
}

#[tokio::test]
async fn locked_field_untouched_and_bad_lock_skips() {
    let (_d, db, root, cache) = test_setup().await;
    seed_two_books(&root);
    scan_and_clear(&db, &root, &cache).await;
    let dune_id = book_id_by_stem(&db, "Herbert, Frank/Dune (1)/book1.epub").await;
    let found_id = book_id_by_stem(&db, "Asimov, Isaac/Foundation (3)/book3.epub").await;
    sqlx::query("UPDATE books SET title = 'Locked Title', metadata_locked_json = '[\"title\", \"description\"]' WHERE id = ?")
            .bind(dune_id)
            .execute(db.pool())
            .await
            .unwrap();
    sqlx::query("UPDATE books SET metadata_locked_json = '{\"foo\": 123}' WHERE id = ?")
        .bind(found_id)
        .execute(db.pool())
        .await
        .unwrap();
    let calibre = _d.path().join("metadata.db");
    make_calibre_db(&calibre, "Dune", "Dune Saga").await;
    let rep = import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
        .await
        .unwrap();
    assert_eq!(rep.books_seen, 2);
    assert_eq!(rep.books_matched, 1);
    assert_eq!(rep.books_skipped, 1);
    assert!(
        rep.warnings
            .iter()
            .any(|w| w.contains("metadata_locked_json"))
    );
    let dune = db.get_book(dune_id).await.unwrap();
    assert_eq!(dune.title, "Locked Title");
    // Locked book still received unlocked fields.
    assert!(dune.series_id.is_some());
    let found = db.get_book(found_id).await.unwrap();
    assert_eq!(found.title, "");
}

#[tokio::test]
async fn dry_run_writes_nothing() {
    let (_d, db, root, cache) = test_setup().await;
    seed_two_books(&root);
    scan_and_clear(&db, &root, &cache).await;
    let calibre = _d.path().join("metadata.db");
    make_calibre_db(&calibre, "Dune", "Dune Saga").await;
    let rep = import_collection(&db, 1, &calibre, &CalibreImportOptions { dry_run: true })
        .await
        .unwrap();
    assert_eq!(rep.books_matched, 2);
    assert!(rep.fields_filled > 0);
    let dune_id = book_id_by_stem(&db, "Herbert, Frank/Dune (1)/book1.epub").await;
    let dune = db.get_book(dune_id).await.unwrap();
    assert_eq!(dune.title, "");
    assert_eq!(db.count_book_authors(dune_id).await.unwrap(), 0);
    assert!(db.list_field_values(dune_id).await.unwrap().is_empty());
    let n: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM field_definitions WHERE key = 'calibre:notes'")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(n, 0, "dry run must not persist field definitions");
    let outbox = db.outbox_claim(100, 60, "w").await.unwrap();
    assert!(!outbox.iter().any(|r| r.topic == "calibre.imported"));
    // Real run then fills.
    let rep2 = import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
        .await
        .unwrap();
    assert_eq!(rep2.books_matched, 2);
    assert_eq!(db.get_book(dune_id).await.unwrap().title, "Dune");
}

#[tokio::test]
async fn ambiguous_match_skips_and_bad_db_bails() {
    let (_d, db, root, cache) = test_setup().await;
    write_epub(&root, "Shared/Title (1)/a.epub", "a");
    write_epub(&root, "Shared/Title (1)/b.epub", "b");
    {
        let opts = test_opts(&cache);
        scan_collection(&db, "main", &opts).await.unwrap();
    }
    let calibre = _d.path().join("metadata.db");
    make_calibre_db(&calibre, "Dune", "Dune Saga").await;
    {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&calibre)
            .create_if_missing(false);
        let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
        sqlx::query("UPDATE books SET path = 'Shared/Title (1)' WHERE id = 1")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }
    let rep = import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
        .await
        .unwrap();
    assert!(rep.warnings.iter().any(|w| w.contains("ambiguous")));
    assert_eq!(rep.books_matched, 0);
    // Missing file and missing books table are hard errors.
    assert!(
        import_collection(
            &db,
            1,
            _d.path().join("nope.db").as_path(),
            &CalibreImportOptions::default()
        )
        .await
        .is_err()
    );
    let empty_db = _d.path().join("empty.db");
    {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&empty_db)
            .create_if_missing(true);
        let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
        sqlx::query("CREATE TABLE other (id INTEGER)")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }
    let err = import_collection(&db, 1, &empty_db, &CalibreImportOptions::default())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no 'books' table"));
}
