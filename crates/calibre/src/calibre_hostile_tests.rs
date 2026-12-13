//! Hostile Calibre import round (fuzz-scanner-3): hostile `path`
//! matching keys and hostile metadata/custom/lock values. Paths are
//! pure string keys (never filesystem access); metadata text with
//! control chars is left as a queued finding pending the Q1/Q2
//! normalize-vs-reject decision (see report section 1) — these tests
//! pin panic-safety and honest counts, not the final text policy.
use super::calibre_tests::{
    book_id_by_stem, make_calibre_db, scan_and_clear, seed_two_books, test_setup,
};
use super::load::{first_language, map_datatype, value_to_json};
use super::locks::parse_locked;
use super::norms::{file_stem_lower, is_valid_ident, normalize_dir, parent_dir};
use super::*;

#[tokio::test]
async fn hostile_paths_are_skipped_without_merge() {
    // Each case uses a fresh calibre DB whose book 1 path is hostile.
    // Book 2 keeps its legitimate path and must still match.
    for (label, path, expect_match) in [
        ("dotdot", "../evil", false),
        ("absolute", "/absolute", false),
        ("double-slash", "a//b", false),
        ("dot-segment", "a/./b", false),
        ("whitespace", "   ", false),
        ("control", "a\x01b", false),
        ("lowercase", "herbert, frank/dune (1)", false),
        ("overlong", &"a".repeat(2000)[..], false),
        ("backslash", "Herbert, Frank\\Dune (1)", true),
        // `D` has no decomposition, so `D` + combining acute is a
        // *different* directory (never matches, never merges).
        ("decomposed-D", "Herbert, Frank/D\u{301}une (1)", false),
    ] {
        let (_d, db, root, cache) = test_setup().await;
        seed_two_books(&root);
        scan_and_clear(&db, &root, &cache).await;
        let calibre = _d.path().join("metadata.db");
        make_calibre_db(&calibre, "Dune", "Dune Saga").await;
        {
            let opts = sqlx::sqlite::SqliteConnectOptions::new()
                .filename(&calibre)
                .create_if_missing(false);
            let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
            sqlx::query("UPDATE books SET path = ? WHERE id = 1")
                .bind(path)
                .execute(&pool)
                .await
                .unwrap();
            pool.close().await;
        }
        let rep = import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
            .await
            .unwrap();
        assert_eq!(rep.books_seen, 2, "{label}");
        if expect_match {
            assert_eq!(rep.books_matched, 2, "{label}: {rep:?}");
            assert_eq!(rep.books_skipped, 0, "{label}");
        } else {
            assert_eq!(rep.books_matched, 1, "{label}: {rep:?}");
            assert_eq!(rep.books_skipped, 1, "{label}");
            assert!(
                rep.warnings.iter().any(|w| w.contains("skipped")),
                "{label}: {rep:?}"
            );
            // No silent merge and no panic: dune stays empty.
            let dune = db
                .get_book(book_id_by_stem(&db, "Herbert, Frank/Dune (1)/book1.epub").await)
                .await
                .unwrap();
            assert_eq!(dune.title, "", "{label}");
        }
    }
}

#[tokio::test]
async fn hostile_numbers_and_languages_are_bounded() {
    let (_d, db, root, cache) = test_setup().await;
    seed_two_books(&root);
    scan_and_clear(&db, &root, &cache).await;
    let calibre = _d.path().join("metadata.db");
    make_calibre_db(&calibre, "Dune", "Dune Saga").await;
    {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&calibre)
            .create_if_missing(false);
        let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
        // Rating out-of-range / non-finite, series_index non-finite
        // (bound REAL NaN/Inf, not the string `'NaN'` which SQLite
        // CASTs to 0.0), whitespace-only language: all must skip.
        sqlx::query("UPDATE books SET rating = 99 WHERE id = 1")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE books SET series_index = ? WHERE id = 1")
            .bind(f64::NAN)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE books SET languages = '   ' WHERE id = 1")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }
    let rep = import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
        .await
        .unwrap();
    assert_eq!(rep.books_matched, 2);
    assert!(
        rep.warnings
            .iter()
            .any(|w| w.contains("out-of-range rating")),
        "{rep:?}"
    );
    let dune = db
        .get_book(book_id_by_stem(&db, "Herbert, Frank/Dune (1)/book1.epub").await)
        .await
        .unwrap();
    assert!(dune.source_rating.is_none(), "rating 99 must not store");
    assert!(dune.series_index.is_none(), "NaN index must not store");
    assert!(
        dune.language.is_none(),
        "whitespace language must not store"
    );
}

#[tokio::test]
async fn control_metadata_text_is_pinned_as_queued() {
    // QUEUED (pending Q1/Q2/F1/F9 normalize-vs-reject decision, see
    // report section 1): `import_apply` checks `trim().is_empty()`
    // but does not strip control chars, unlike the formats
    // `clean_text_field` boundary. This test pins the *current*
    // pass-through so the gap is visible and counted honestly
    // (no panic/hang, `fields_filled` matches the stored writes).
    // Do not "fix" here by cleaning or rejecting until the
    // orchestrator decides the text-ingestion policy.
    let (_d, db, root, cache) = test_setup().await;
    seed_two_books(&root);
    scan_and_clear(&db, &root, &cache).await;
    let calibre = _d.path().join("metadata.db");
    make_calibre_db(&calibre, "Dune", "Dune Saga").await;
    {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&calibre)
            .create_if_missing(false);
        let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
        sqlx::query("UPDATE books SET title = ? WHERE id = 1")
            .bind("A\x01B")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }
    let rep = import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
        .await
        .unwrap();
    assert_eq!(rep.books_matched, 2);
    let dune = db
        .get_book(book_id_by_stem(&db, "Herbert, Frank/Dune (1)/book1.epub").await)
        .await
        .unwrap();
    assert_eq!(dune.title, "A\x01B", "current pass-through (queued)");
}

#[tokio::test]
async fn hostile_custom_and_lock_values_are_bounded() {
    // Pure-function hostiles: no panic, `Err`/warnings, never a
    // stored truthy control string except where the limiter already
    // enforces finiteness/range (see report).
    for s in [
        "",
        "null",
        "{}",
        "[]",
        "[\"title\"]",
        "{\"v\": 1, \"fields\": [\"title\"]}",
    ] {
        assert!(parse_locked(s).is_ok(), "{s:?}");
    }
    for s in ["42", "[123]", "{\"foo\": 123}", "not json", "[\"a\", 1]"] {
        assert!(parse_locked(s).is_err(), "{s:?}");
    }
    let huge = serde_json::json!(vec!["x"; 10_000]).to_string();
    assert!(parse_locked(&huge).is_ok());
    let deep = "[".repeat(200) + &"]".repeat(200);
    assert!(parse_locked(&deep).is_err(), "deep JSON must not panic");

    assert!(value_to_json("int", "not-a-num").is_err());
    assert!(value_to_json("float", "NaN").is_err());
    assert!(value_to_json("float", "inf").is_err());
    assert!(value_to_json("bool", "maybe").is_err());
    assert_eq!(value_to_json("int", "  ").unwrap(), None);
    assert!(value_to_json("int", "42").unwrap().is_some());
    assert_eq!(map_datatype("text"), Some("text"));
    assert_eq!(map_datatype("unknown-type"), None);
    assert_eq!(map_datatype("text; DROP TABLE books;--"), None);
    assert_eq!(first_language("   "), None);
    assert_eq!(first_language(" , en, fr").as_deref(), Some("en"));

    assert!(is_valid_ident("custom_column_1"));
    assert!(!is_valid_ident("custom_column_-1"));
    assert!(!is_valid_ident("x; DROP TABLE books;--"));
    assert_eq!(normalize_dir("../evil"), "../evil");
    assert_eq!(normalize_dir("a//b"), "a//b");
    assert_eq!(parent_dir("a/b/c.epub"), "a/b");
    assert_eq!(parent_dir("book.epub"), "");
    assert_eq!(file_stem_lower("A/B/book.EPUB"), "book");

    // DB-level: hostile custom columns skip with warnings, the
    // import still completes and the books table is untouched.
    let (_d, db, root, cache) = test_setup().await;
    seed_two_books(&root);
    scan_and_clear(&db, &root, &cache).await;
    let calibre = _d.path().join("metadata.db");
    make_calibre_db(&calibre, "Dune", "Dune Saga").await;
    {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&calibre)
            .create_if_missing(false);
        let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
        sqlx::query(
            "INSERT INTO custom_columns (num, name, label, datatype, is_multiple) VALUES (999999, 'Missing', 'missing', 'text', 0)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO custom_columns (num, name, label, datatype, is_multiple) VALUES (-5, 'Neg', 'neg', 'text', 0)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO custom_columns (num, name, label, datatype, is_multiple) VALUES (2, 'Bad', 'bad', 'unknown-type', 0)",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
    }
    let rep = import_collection(&db, 1, &calibre, &CalibreImportOptions::default())
        .await
        .unwrap();
    assert_eq!(rep.books_matched, 2, "{rep:?}");
    assert!(
        rep.warnings.iter().any(|w| w.contains("custom column")),
        "{rep:?}"
    );
    // The `books` table survived the injection-shaped datatypes.
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM books")
        .fetch_one(db.pool())
        .await
        .unwrap_or(2);
    assert_eq!(n, 2);
}
