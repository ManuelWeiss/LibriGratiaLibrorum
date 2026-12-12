use super::*;
use lgl_core::CollectionMode;

#[test]
fn empty_batch_never_rescans() {
    assert!(!should_rescan(&[], Path::new("/data/cache")));
    assert!(!should_rescan(&[], Path::new("")));
}

#[test]
fn ordinary_paths_trigger_rescan() {
    let cache = Path::new("/data/cache");
    // Any extension (or none): the scanner owns that decision.
    let cases = [
        "/lib/book.epub",
        "/lib/notes.txt",
        "/lib/no-extension",
        "/lib/sub/dir/book.mobi",
        "book.epub",
        "./book.epub",
        "../book.epub",
        "/lib/book.epub.",
        "/lib/book",
    ];
    for case in cases {
        assert!(
            should_rescan(&[PathBuf::from(case)], cache),
            "{case} should trigger a rescan"
        );
    }
}

#[test]
fn cache_dir_events_are_ignored() {
    let cache = Path::new("/data/cache");
    assert!(!should_rescan(
        &[PathBuf::from("/data/cache/cover.png")],
        cache
    ));
    // The cache directory itself counts as under itself.
    assert!(!should_rescan(&[PathBuf::from("/data/cache")], cache));
    // A sibling sharing a name prefix is not under the cache.
    assert!(should_rescan(
        &[PathBuf::from("/data/cache2/book.epub")],
        cache
    ));
    // Relative forms compare fine too (Watcher passes root-relative).
    assert!(!should_rescan(
        &[PathBuf::from("cache/cover.png")],
        Path::new("cache")
    ));
    assert!(should_rescan(
        &[PathBuf::from("other/book.epub")],
        Path::new("cache")
    ));
    // Empty cache_dir ignores nothing.
    assert!(should_rescan(
        &[PathBuf::from("/lib/book.epub")],
        Path::new("")
    ));
    // Anything else in the batch still triggers.
    assert!(should_rescan(
        &[
            PathBuf::from("/data/cache/x.png"),
            PathBuf::from("/lib/book.epub"),
        ],
        cache
    ));
}

#[test]
fn hidden_components_are_ignored() {
    let cache = Path::new("/data/cache");
    let hidden = [
        "/lib/.hidden/book.epub",
        "/lib/sub/.hidden/book.epub",
        "/lib/.hidden",
        "/lib/.book.epub",
        ".git/config",
        "sub/.config/x",
        // Literal rule: any component, including the root itself.
        "/.lib/book.epub",
    ];
    for case in hidden {
        assert!(
            !should_rescan(&[PathBuf::from(case)], cache),
            "{case} should be ignored"
        );
    }
    // Parent-dir components are navigation, not hidden components.
    assert!(should_rescan(
        &[PathBuf::from("/lib/../lib/book.epub")],
        cache
    ));
    // A dot inside (not at the start of) a component is not hidden.
    assert!(should_rescan(
        &[PathBuf::from("/lib/sub.dir/book.epub")],
        cache
    ));
}

#[test]
fn temp_names_are_ignored() {
    let cache = Path::new("/data/cache");
    let temp = [
        "/lib/book.epub.part",
        "/lib/book.tmp",
        "/lib/book.lgl-tmp-12345",
        "/lib/book.lgl-tmp-abc.epub",
        "/lib/BOOK.PART",
        "/lib/Book.TMP",
        "/lib/Book.LGL-TMP-1",
        "/lib/.lgl-tmp-1",
    ];
    for case in temp {
        assert!(
            !should_rescan(&[PathBuf::from(case)], cache),
            "{case} should be ignored"
        );
    }
    // Near-misses are not temp names.
    let normal = [
        "/lib/book.partial",
        "/lib/book.stmp",
        "/lib/part",
        "/lib/tmp",
        "/lib/book.lgl-tmp",
        "/lib/book.PARTX",
        // Temp-looking *directory* with a normal file inside.
        "/lib/dir.tmp/book.epub",
    ];
    for case in normal {
        assert!(
            should_rescan(&[PathBuf::from(case)], cache),
            "{case} should trigger a rescan"
        );
    }
}

#[test]
fn batch_triggers_if_any_path_does() {
    let cache = Path::new("/data/cache");
    assert!(should_rescan(
        &[
            PathBuf::from("/lib/.hidden/book.epub"),
            PathBuf::from("/lib/book.epub.part"),
            PathBuf::from("/lib/book.epub"),
        ],
        cache
    ));
    assert!(!should_rescan(
        &[
            PathBuf::from("/lib/.hidden/book.epub"),
            PathBuf::from("/data/cache/cover.png"),
            PathBuf::from("/lib/book.epub.tmp"),
        ],
        cache
    ));
}

/// Minimal valid EPUB so `scan_collection` has something to ingest.
pub(crate) fn sample_epub(title: &str) -> Vec<u8> {
    let container = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;
    let opf = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>{title}</dc:title>
    <dc:creator>Author</dc:creator>
    <dc:language>en</dc:language>
  </metadata>
  <manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="t"/></spine>
</package>"#
    );
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in [
        ("mimetype", "application/epub+zip".as_bytes()),
        ("META-INF/container.xml", container.as_bytes()),
        ("OEBPS/content.opf", opf.as_bytes()),
        ("OEBPS/t.xhtml", b"<html></html>" as &[u8]),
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

pub(crate) async fn setup() -> (tempfile::TempDir, Db, PathBuf, PathBuf, i64) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    std::fs::create_dir_all(&root).unwrap();
    let cache = dir.path().join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let db = Db::open(&dir.path().join("db.sqlite")).await.unwrap();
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
    (dir, db, root, cache, coll.id)
}

/// Extract `generation` from a `scan.finished` outbox payload. The
/// payload is produced by our own scanner, so a substring scan is
/// enough for a test helper (str::parse stops at the comma).
pub(crate) fn payload_generation(payload: &str) -> Option<i64> {
    let key = "\"generation\":";
    let rest = payload[payload.find(key)? + key.len()..].trim_start();
    rest[..rest.find(',')?].parse().ok()
}
