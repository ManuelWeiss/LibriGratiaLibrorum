use crate::locks::parse_locked;
use lgl_core::CollectionMode;
use lgl_formats::ParseLimits;
use lgl_scanner::{ScanOptions, scan_collection};
use lgl_storage::Db;
use std::path::{Path, PathBuf};

/// `..Default::default()` keeps this literal correct both when the
/// scanner is built without its `s3` feature (where every field is
/// named, hence `needless_update`) and with it (where `s3_store`
/// defaults to None). The allow is inert in the latter state.
#[allow(clippy::needless_update)]
pub(crate) fn test_opts(cache: &Path) -> ScanOptions {
    ScanOptions {
        deep: false,
        ignore_patterns: Vec::new(),
        cache_dir: cache.to_path_buf(),
        parse_limits: ParseLimits::default(),
        embedder: None,
        progress: None,
        ..Default::default()
    }
}

pub(crate) fn minimal_epub(marker: &str) -> Vec<u8> {
    let container = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"></metadata>
  <manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="t"/></spine>
</package>"#;
    let xhtml = format!("<html><body>{marker}</body></html>");
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in [
        ("mimetype", "application/epub+zip".as_bytes()),
        ("META-INF/container.xml", container.as_bytes()),
        ("OEBPS/content.opf", opf.as_bytes()),
        ("OEBPS/t.xhtml", xhtml.as_bytes()),
    ] {
        w.start_file(
            name,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        use std::io::Write as _;
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

pub(crate) fn write_epub(root: &Path, rel: &str, marker: &str) {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(p, minimal_epub(marker)).unwrap();
}

pub(crate) async fn test_setup() -> (tempfile::TempDir, Db, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    std::fs::create_dir_all(&root).unwrap();
    let cache = dir.path().join("cache");
    let db = Db::open(&dir.path().join("lib.sqlite")).await.unwrap();
    db.create_collection(
        "main",
        root.to_str().unwrap(),
        CollectionMode::Readonly,
        false,
        None,
    )
    .await
    .unwrap();
    (dir, db, root, cache)
}

pub(crate) async fn clear_metadata(db: &Db) {
    sqlx::query(
        "UPDATE books SET title = '', title_sort = '', series_id = NULL,
             series_index = NULL, publisher_id = NULL, pubdate = NULL,
             language = NULL, description = NULL, source_rating = NULL",
    )
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("DELETE FROM book_authors")
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("DELETE FROM book_tags")
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("DELETE FROM identifiers")
        .execute(db.pool())
        .await
        .unwrap();
}

pub(crate) async fn make_calibre_db(path: &Path, title1: &str, series1: &str) {
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true);
    let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
    let ddl = [
        "CREATE TABLE books (id INTEGER PRIMARY KEY, title TEXT, sort TEXT, timestamp TEXT, pubdate TEXT, series_index REAL, author_sort TEXT, icons TEXT, last_modified TEXT, path TEXT, languages TEXT, rating INTEGER, metadata_locked_json TEXT)",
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
        "CREATE TABLE custom_columns (id INTEGER PRIMARY KEY, num INTEGER, name TEXT, label TEXT, datatype TEXT, is_multiple INTEGER, normalized INTEGER, editable INTEGER, display_in INTEGER)",
        "CREATE TABLE custom_column_1 (id INTEGER PRIMARY KEY, book INTEGER, val TEXT)",
    ];
    for s in ddl {
        sqlx::query(s).execute(&pool).await.unwrap();
    }
    sqlx::query(
        "INSERT INTO authors (id, name, sort) VALUES (1, 'Frank Herbert', 'Herbert, Frank')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO tags (id, name, sort) VALUES (1, 'Sci-Fi', 'Sci-Fi')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO series (id, name, sort) VALUES (1, ?, ?)")
        .bind(series1)
        .bind(series1)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO publishers (id, name, sort) VALUES (1, 'Ace', 'Ace')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
            "INSERT INTO books (id, title, sort, pubdate, series_index, author_sort, path, languages, rating, metadata_locked_json)
             VALUES (1, ?, 'dune', '1965-08-01', 1.0, 'Herbert, Frank', 'Herbert, Frank/Dune (1)', 'en', 8, '{}')",
        )
        .bind(title1)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
            "INSERT INTO books (id, title, sort, pubdate, series_index, author_sort, path, languages, rating, metadata_locked_json)
             VALUES (2, 'Foundation', 'foundation', '1951-06-01', NULL, 'Asimov, Isaac', 'Asimov, Isaac/Foundation (3)', 'en', 0, NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
    for (book, author) in [(1, 1)] {
        sqlx::query("INSERT INTO books_authors_link (book, author) VALUES (?, ?)")
            .bind(book)
            .bind(author)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO books_tags_link (book, tag) VALUES (1, 1)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO books_series_link (book, series) VALUES (1, 1)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO books_publishers_link (book, publisher) VALUES (1, 1)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO identifiers (book, type, val) VALUES (1, 'isbn', '9780441007318')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO comments (book, text) VALUES (1, '<p>Desert planet.</p>')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
            "INSERT INTO custom_columns (num, name, label, datatype, is_multiple) VALUES (1, 'Notes', 'notes', 'text', 0)",
        )
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO custom_column_1 (book, val) VALUES (1, 'shelf A')")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
}

pub(crate) fn seed_two_books(root: &Path) {
    write_epub(root, "Herbert, Frank/Dune (1)/book1.epub", "one");
    write_epub(root, "Asimov, Isaac/Foundation (3)/book3.epub", "three");
}

pub(crate) async fn scan_and_clear(db: &Db, _root: &Path, cache: &Path) {
    let opts = test_opts(cache);
    scan_collection(db, "main", &opts).await.unwrap();
    clear_metadata(db).await;
}

pub(crate) async fn book_id_by_stem(db: &Db, raw: &str) -> i64 {
    let files = db.list_files_by_collection(1).await.unwrap();
    files
        .iter()
        .find(|f| f.rel_path_raw == raw)
        .map(|f| f.book_id)
        .unwrap()
}

#[test]
fn locked_parser_shapes() {
    assert!(parse_locked("").unwrap().is_empty());
    assert!(parse_locked("null").unwrap().is_empty());
    assert!(parse_locked("{}").unwrap().is_empty());
    assert!(parse_locked("[]").unwrap().is_empty());
    assert!(
        parse_locked("[\"title\", \"series\"]")
            .unwrap()
            .contains("title")
    );
    assert!(
        parse_locked("{\"v\": 1, \"fields\": [\"title\"]}")
            .unwrap()
            .contains("title")
    );
    assert!(parse_locked("42").is_err());
    assert!(parse_locked("[123]").is_err());
    assert!(parse_locked("{\"foo\": 123}").is_err());
}
