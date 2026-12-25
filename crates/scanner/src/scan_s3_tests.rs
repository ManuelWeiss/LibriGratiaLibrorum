//! S3 scanner tests (Slice 4, ADR-0004 D2-A).
//!
//! All tests are `#[cfg(feature = "s3")]` (the module is only
//! compiled with the feature) and run against the in-memory
//! [`FakeObjectStore`] — never a live bucket. Fixtures reuse the
//! local scanner helpers (`sample_epub`, `test_opts`) and the
//! `alice`/`bob`-free single-collection DB shape; only the
//! collection + object seeding is s3-specific.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_core::Stream;
use lgl_core::CollectionMode;
use lgl_s3::{FakeObjectStore, InputStream, ObjectStore, ObjectStoreError};
use lgl_storage::Db;

use crate::scanner_tests::{sample_epub, sample_file, test_opts};
use crate::{ScanOutcome, ScanReport, scan_collection};

/// One-shot input stream over in-memory bytes (test helper,
/// mirrors `lgl-s3`'s own test helper).
struct TestInput {
    chunks: std::vec::IntoIter<Result<Bytes, ObjectStoreError>>,
}

impl Stream for TestInput {
    type Item = Result<Bytes, ObjectStoreError>;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Ready(self.chunks.next())
    }
}

fn input_of(data: Vec<u8>) -> InputStream {
    let chunks = data
        .chunks(65_536)
        .map(|c| Ok(Bytes::copy_from_slice(c)))
        .collect::<Vec<_>>()
        .into_iter();
    Box::pin(TestInput { chunks })
}

async fn put(store: &FakeObjectStore, bucket: &str, key: &str, bytes: &[u8]) {
    store
        .put(bucket, key, input_of(bytes.to_vec()), bytes.len() as u64)
        .await
        .unwrap();
}

struct S3Fixture {
    _dir: tempfile::TempDir,
    db: Db,
    store: FakeObjectStore,
    cache: std::path::PathBuf,
    bucket: String,
    prefix: String,
}

async fn s3_setup(bucket: &str, prefix: &str, versioned: bool) -> S3Fixture {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("lib.sqlite")).await.unwrap();
    db.create_s3_collection(
        "s3-main",
        bucket,
        prefix,
        None,
        None,
        CollectionMode::Readonly,
        false,
        None,
    )
    .await
    .unwrap();
    let store = FakeObjectStore::new();
    store.create_bucket(bucket);
    if versioned {
        store.enable_versioning(bucket);
    }
    S3Fixture {
        cache: dir.path().join("cache"),
        _dir: dir,
        db,
        store,
        bucket: bucket.to_string(),
        prefix: prefix.to_string(),
    }
}

async fn s3_scan(fx: &S3Fixture) -> ScanReport {
    let mut opts = test_opts(&fx.cache);
    opts.s3_store = Some(Arc::new(fx.store.clone()) as Arc<dyn ObjectStore>);
    scan_collection(&fx.db, "s3-main", &opts).await.unwrap()
}

fn key_of(fx: &S3Fixture, rel: &str) -> String {
    lgl_s3::object_key(&fx.prefix, rel)
}

#[tokio::test]
async fn s3_adds_and_converges_unversioned() {
    let fx = s3_setup("bkt", "books/main", false).await;
    put(
        &fx.store,
        &fx.bucket,
        &key_of(&fx, "a.epub"),
        &sample_epub("A", "Auth", "one"),
    )
    .await;
    put(
        &fx.store,
        &fx.bucket,
        &key_of(&fx, "sub/b.epub"),
        &sample_epub("B", "Auth", "two"),
    )
    .await;
    // A MOBI proves format parity (content probing, not extension).
    put(
        &fx.store,
        &fx.bucket,
        &key_of(&fx, "c.mobi"),
        &sample_file("c.mobi", "C", "Auth", "three"),
    )
    .await;
    let r1 = s3_scan(&fx).await;
    assert_eq!(r1.outcome, ScanOutcome::Completed, "{:?}", r1.warnings);
    assert_eq!(r1.added, 3, "{:?}", r1.warnings);
    let rows = fx.db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|r| r.status == "present"));
    // Unversioned buckets report no version id (sanity).
    let meta = fx
        .store
        .stat(&fx.bucket, &key_of(&fx, "a.epub"))
        .await
        .unwrap();
    assert_eq!(meta.version_id, None);
    // Second scan: fingerprint-verified touches, zero counts.
    let r2 = s3_scan(&fx).await;
    assert_eq!(
        (r2.added, r2.updated, r2.moved, r2.missing),
        (0, 0, 0, 0),
        "{:?}",
        r2.warnings
    );
    assert_eq!(r2.outcome, ScanOutcome::Completed, "{:?}", r2.warnings);
    // Stored mtime is second-precision (LastModified).
    assert_eq!(
        rows[0].mtime_ns % 1_000_000_000,
        0,
        "second precision: {}",
        rows[0].mtime_ns
    );
}

#[tokio::test]
async fn s3_updated_same_size_via_fingerprint_versioned() {
    // Same-second, same-size re-PUT: size + second-precision
    // mtime alone cannot prove "unchanged" — the ranged
    // fingerprint must decide. Versioning is enabled so the
    // re-PUT also bumps `version_id` (pinned on stat).
    let fx = s3_setup("bkt", "books/main", true).await;
    let v1 = sample_epub("A", "Auth", "one");
    let v2 = sample_epub("B", "Auth", "two");
    assert_eq!(v1.len(), v2.len(), "test needs equal-size bytes");
    assert_ne!(v1, v2);
    put(&fx.store, &fx.bucket, &key_of(&fx, "a.epub"), &v1).await;
    let r1 = s3_scan(&fx).await;
    assert_eq!(r1.added, 1, "{:?}", r1.warnings);
    let ver1 = fx
        .store
        .stat(&fx.bucket, &key_of(&fx, "a.epub"))
        .await
        .unwrap()
        .version_id;
    assert!(ver1.is_some(), "versioned bucket must report version_id");
    put(&fx.store, &fx.bucket, &key_of(&fx, "a.epub"), &v2).await;
    let ver2 = fx
        .store
        .stat(&fx.bucket, &key_of(&fx, "a.epub"))
        .await
        .unwrap()
        .version_id;
    assert_ne!(ver1, ver2, "re-PUT bumps the version id");
    let r2 = s3_scan(&fx).await;
    assert_eq!(r2.updated, 1, "{:?}", r2.warnings);
    assert_eq!(r2.added, 0, "{:?}", r2.warnings);
    let rows = fx.db.list_files_by_collection(1).await.unwrap();
    let book = fx.db.get_book(rows[0].book_id).await.unwrap();
    assert_eq!(book.title, "B", "refresh parsed the new bytes");
}

#[tokio::test]
async fn s3_updated_unversioned_via_etag_and_fingerprint() {
    // Unversioned buckets: no version id, but the ETag still
    // changes per PUT. The local quick-path would miss a
    // same-size same-mtime overwrite; the S3 fingerprint probe
    // must catch it.
    let fx = s3_setup("bkt", "books/main", false).await;
    let v1 = sample_epub("A", "Auth", "one");
    let v2 = sample_epub("B", "Auth", "two");
    assert_eq!(v1.len(), v2.len());
    put(&fx.store, &fx.bucket, &key_of(&fx, "a.epub"), &v1).await;
    let r1 = s3_scan(&fx).await;
    assert_eq!(r1.added, 1, "{:?}", r1.warnings);
    let etag1 = fx
        .store
        .stat(&fx.bucket, &key_of(&fx, "a.epub"))
        .await
        .unwrap()
        .etag;
    put(&fx.store, &fx.bucket, &key_of(&fx, "a.epub"), &v2).await;
    let etag2 = fx
        .store
        .stat(&fx.bucket, &key_of(&fx, "a.epub"))
        .await
        .unwrap()
        .etag;
    assert_ne!(etag1, etag2, "re-PUT bumps the etag");
    // Identical-bytes re-PUT verifies as a touch (fingerprint
    // authority): first prove the no-op, then the real change.
    put(&fx.store, &fx.bucket, &key_of(&fx, "a.epub"), &v2).await;
    let r_touch = s3_scan(&fx).await;
    // Content changed v1->v2, so this scan IS the update.
    assert_eq!(r_touch.updated, 1, "{:?}", r_touch.warnings);
    put(&fx.store, &fx.bucket, &key_of(&fx, "a.epub"), &v2).await;
    let r_noop = s3_scan(&fx).await;
    assert_eq!(
        (r_noop.updated, r_noop.added),
        (0, 0),
        "identical bytes re-PUT is a touch: {:?}",
        r_noop.warnings
    );
}

#[tokio::test]
async fn s3_moved_by_hash() {
    let fx = s3_setup("bkt", "books/main", false).await;
    let bytes = sample_epub("A", "Auth", "one");
    put(&fx.store, &fx.bucket, &key_of(&fx, "a.epub"), &bytes).await;
    s3_scan(&fx).await;
    let before = fx.db.list_files_by_collection(1).await.unwrap();
    assert_eq!(before.len(), 1);
    let book_id = before[0].book_id;
    fx.store
        .delete(&fx.bucket, &key_of(&fx, "a.epub"))
        .await
        .unwrap();
    put(&fx.store, &fx.bucket, &key_of(&fx, "renamed.epub"), &bytes).await;
    let r = s3_scan(&fx).await;
    assert_eq!(r.moved, 1, "{:?}", r.warnings);
    assert_eq!(r.added, 0, "{:?}", r.warnings);
    let after = fx.db.list_files_by_collection(1).await.unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].book_id, book_id);
    assert_eq!(after[0].rel_path_raw, "renamed.epub");
    assert_eq!(
        after[0].status, "present",
        "moved row must not be marked missing in the same scan"
    );
}

#[tokio::test]
async fn s3_missing_marked_and_restored() {
    let fx = s3_setup("bkt", "books/main", false).await;
    let bytes = sample_epub("A", "Auth", "one");
    put(&fx.store, &fx.bucket, &key_of(&fx, "a.epub"), &bytes).await;
    s3_scan(&fx).await;
    fx.store
        .delete(&fx.bucket, &key_of(&fx, "a.epub"))
        .await
        .unwrap();
    let r = s3_scan(&fx).await;
    assert_eq!(r.outcome, ScanOutcome::Completed, "{:?}", r.warnings);
    assert_eq!(r.missing, 1, "{:?}", r.warnings);
    let rows = fx.db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows[0].status, "missing");
    put(&fx.store, &fx.bucket, &key_of(&fx, "a.epub"), &bytes).await;
    let r2 = s3_scan(&fx).await;
    assert_eq!(r2.restored, 1, "{:?}", r2.warnings);
    let rows2 = fx.db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows2[0].status, "present");
}

#[tokio::test]
async fn s3_enumeration_error_blocks_missing_marking() {
    let fx = s3_setup("bkt", "books/main", false).await;
    put(
        &fx.store,
        &fx.bucket,
        &key_of(&fx, "a.epub"),
        &sample_epub("A", "Auth", "one"),
    )
    .await;
    let r1 = s3_scan(&fx).await;
    assert_eq!(r1.added, 1, "{:?}", r1.warnings);
    fx.store
        .delete(&fx.bucket, &key_of(&fx, "a.epub"))
        .await
        .unwrap();
    fx.store.inject_failure(
        "list",
        ObjectStoreError::Transient("list: http 500".to_string()),
    );
    let r2 = s3_scan(&fx).await;
    assert_eq!(
        r2.outcome,
        ScanOutcome::CompletedWithWarnings,
        "{:?}",
        r2.warnings
    );
    assert_eq!(r2.missing, 0, "{:?}", r2.warnings);
    assert!(
        r2.warnings.iter().any(|w| w.starts_with("s3 list failed")),
        "{:?}",
        r2.warnings
    );
    let rows = fx.db.list_files_by_collection(1).await.unwrap();
    assert_eq!(
        rows[0].status, "present",
        "enumeration error must not mark missing"
    );
    // Next clean scan marks it missing.
    let r3 = s3_scan(&fx).await;
    assert_eq!(r3.missing, 1, "{:?}", r3.warnings);
    let rows2 = fx.db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows2[0].status, "missing");
}

#[tokio::test]
async fn s3_missing_bucket_is_whole_scan_failure() {
    // A collection pointing at a bucket that was never created:
    // the scan fails closed (warnings, no missing-marking), never
    // "everything is missing".
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("lib.sqlite")).await.unwrap();
    db.create_s3_collection(
        "s3-main",
        "no-such-bucket",
        "books/main",
        None,
        None,
        CollectionMode::Readonly,
        false,
        None,
    )
    .await
    .unwrap();
    let store = FakeObjectStore::new();
    store.create_bucket("other-bucket");
    put(
        &store,
        "other-bucket",
        "books/main/a.epub",
        &sample_epub("A", "Auth", "one"),
    )
    .await;
    let mut opts = test_opts(dir.path());
    opts.s3_store = Some(Arc::new(store) as Arc<dyn ObjectStore>);
    let r = scan_collection(&db, "s3-main", &opts).await.unwrap();
    assert_eq!(
        r.outcome,
        ScanOutcome::CompletedWithWarnings,
        "{:?}",
        r.warnings
    );
    assert_eq!(r.added, 0, "{:?}", r.warnings);
    assert_eq!(r.missing, 0, "{:?}", r.warnings);
    assert!(
        r.warnings.iter().any(|w| w.starts_with("s3 list failed")),
        "{:?}",
        r.warnings
    );
    assert!(db.list_files_by_collection(1).await.unwrap().is_empty());
}

#[tokio::test]
async fn s3_empty_bucket_is_clean_scan() {
    // Bucket exists, holds nothing: Completed with zeros (the
    // empty-vs-missing distinction).
    let fx = s3_setup("bkt", "books/main", false).await;
    let r = s3_scan(&fx).await;
    assert_eq!(r.outcome, ScanOutcome::Completed, "{:?}", r.warnings);
    assert_eq!(
        (r.added, r.updated, r.moved, r.missing, r.restored),
        (0, 0, 0, 0, 0)
    );
}

#[tokio::test]
async fn s3_without_store_aborts() {
    // Positive control for the Slice 1 seam: no store configured
    // (and the feature-off/default path) fails closed with Aborted.
    let fx = s3_setup("bkt", "books/main", false).await;
    put(
        &fx.store,
        &fx.bucket,
        &key_of(&fx, "a.epub"),
        &sample_epub("A", "Auth", "one"),
    )
    .await;
    let opts = test_opts(&fx.cache);
    assert!(opts.s3_store.is_none());
    let r = scan_collection(&fx.db, "s3-main", &opts).await.unwrap();
    assert_eq!(r.outcome, ScanOutcome::Aborted);
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("without an object store")),
        "{:?}",
        r.warnings
    );
    assert!(
        fx.db.list_files_by_collection(1).await.unwrap().is_empty(),
        "aborted scan must not import"
    );
}

#[tokio::test]
async fn s3_unicode_collision_skips_second_and_blocks_missing() {
    let fx = s3_setup("bkt", "books/main", false).await;
    // NFC "café" (U+00E9) vs NFD "cafe" + combining accent (U+0301):
    // same norm, different raw (the local scan_state_tests pair).
    let nfc = "caf\u{e9}.epub";
    let nfd = "cafe\u{301}.epub";
    put(
        &fx.store,
        &fx.bucket,
        &key_of(&fx, nfc),
        &sample_epub("C", "Auth", "x"),
    )
    .await;
    put(
        &fx.store,
        &fx.bucket,
        &key_of(&fx, nfd),
        &sample_epub("C", "Auth", "x"),
    )
    .await;
    put(
        &fx.store,
        &fx.bucket,
        &key_of(&fx, "gone.epub"),
        &sample_epub("G", "Auth", "two"),
    )
    .await;
    let r1 = s3_scan(&fx).await;
    assert_eq!(
        r1.outcome,
        ScanOutcome::CompletedWithWarnings,
        "{:?}",
        r1.warnings
    );
    assert_eq!(r1.added, 2, "{:?}", r1.warnings);
    assert!(
        r1.warnings
            .iter()
            .any(|w| w.starts_with("unicode collision")),
        "{:?}",
        r1.warnings
    );
    let rows = fx.db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 2, "collision keeps one row + gone");
    let raws: Vec<&str> = rows.iter().map(|r| r.rel_path_raw.as_str()).collect();
    assert_eq!(
        raws.iter()
            .filter(|r| r.ends_with(".epub") && r.starts_with("caf"))
            .count(),
        1,
        "{raws:?}"
    );
    // Delete gone: the collision warning persists, so this scan
    // must NOT mark missing (identity ambiguous, fail closed).
    fx.store
        .delete(&fx.bucket, &key_of(&fx, "gone.epub"))
        .await
        .unwrap();
    let r2 = s3_scan(&fx).await;
    assert_eq!(
        r2.outcome,
        ScanOutcome::CompletedWithWarnings,
        "{:?}",
        r2.warnings
    );
    assert_eq!(r2.missing, 0, "{:?}", r2.warnings);
    let rows2 = fx.db.list_files_by_collection(1).await.unwrap();
    let gone = rows2
        .iter()
        .find(|r| r.rel_path_raw == "gone.epub")
        .unwrap();
    assert_eq!(gone.status, "present", "warning scan must not mark missing");
}

#[tokio::test]
async fn s3_hostile_keys_skipped_never_joined() {
    let fx = s3_setup("bkt", "books/main", false).await;
    let good = sample_epub("Good", "Auth", "good");
    put(&fx.store, &fx.bucket, &key_of(&fx, "good.epub"), &good).await;
    // Unsafe keys: `..` segment, empty segment, control char,
    // prefix marker (key == prefix), cross-prefix boundary.
    put(&fx.store, &fx.bucket, "books/main/../escape.epub", &good).await;
    put(&fx.store, &fx.bucket, "books/main/a//b.epub", &good).await;
    put(&fx.store, &fx.bucket, "books/main/bad\nname.epub", &good).await;
    put(&fx.store, &fx.bucket, "books/main", &good).await;
    put(&fx.store, &fx.bucket, "books/main2/x.epub", &good).await;
    // Outside the prefix entirely (S3 list never returns it).
    put(&fx.store, &fx.bucket, "other/x.epub", &good).await;
    let r = s3_scan(&fx).await;
    assert_eq!(r.added, 1, "{:?}", r.warnings);
    let rows = fx.db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].rel_path_raw, "good.epub");
    assert!(
        r.warnings.iter().any(|w| w.contains("skipped s3 key")),
        "{:?}",
        r.warnings
    );
    for w in &r.warnings {
        assert!(!w.contains('\n'), "warnings carry no hostile bytes: {w:?}");
    }
}

#[tokio::test]
async fn s3_stat_failure_skips_only_that_file() {
    let fx = s3_setup("bkt", "books/main", false).await;
    put(
        &fx.store,
        &fx.bucket,
        &key_of(&fx, "a.epub"),
        &sample_epub("A", "Auth", "one"),
    )
    .await;
    put(
        &fx.store,
        &fx.bucket,
        &key_of(&fx, "gone.epub"),
        &sample_epub("G", "Auth", "two"),
    )
    .await;
    let r1 = s3_scan(&fx).await;
    assert_eq!(r1.added, 2, "{:?}", r1.warnings);
    // Genuinely delete gone; a.epub remains but its stat fails.
    fx.store
        .delete(&fx.bucket, &key_of(&fx, "gone.epub"))
        .await
        .unwrap();
    fx.store.inject_failure(
        "stat",
        ObjectStoreError::Transient("stat: http 500".to_string()),
    );
    let r2 = s3_scan(&fx).await;
    assert!(
        r2.warnings
            .iter()
            .any(|w| w.starts_with("stat failed for a.epub")),
        "{:?}",
        r2.warnings
    );
    // Per-file failure never blocks the scan: gone is missing,
    // a.epub stays present (stat_failed excludes it).
    assert_eq!(r2.missing, 1, "{:?}", r2.warnings);
    assert_eq!(r2.outcome, ScanOutcome::Completed, "{:?}", r2.warnings);
    let rows = fx.db.list_files_by_collection(1).await.unwrap();
    assert_eq!(
        rows.iter()
            .find(|r| r.rel_path_raw == "a.epub")
            .unwrap()
            .status,
        "present"
    );
    assert_eq!(
        rows.iter()
            .find(|r| r.rel_path_raw == "gone.epub")
            .unwrap()
            .status,
        "missing"
    );
}

#[tokio::test]
async fn s3_pagination_and_prefix_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("lib.sqlite")).await.unwrap();
    db.create_s3_collection(
        "s3-main",
        "bkt",
        "books/main",
        None,
        None,
        CollectionMode::Readonly,
        false,
        None,
    )
    .await
    .unwrap();
    // Tiny pages: list must still walk every page.
    let store = FakeObjectStore::new().with_page_size(2);
    store.create_bucket("bkt");
    for i in 0..5 {
        put(
            &store,
            "bkt",
            &format!("books/main/file{i}.epub"),
            &sample_epub(&format!("T{i}"), "Auth", &format!("m{i}")),
        )
        .await;
    }
    put(
        &store,
        "bkt",
        "other/outside.epub",
        &sample_epub("Out", "Auth", "out"),
    )
    .await;
    let mut opts = test_opts(dir.path());
    opts.s3_store = Some(Arc::new(store) as Arc<dyn ObjectStore>);
    let r = scan_collection(&db, "s3-main", &opts).await.unwrap();
    assert_eq!(r.added, 5, "{:?}", r.warnings);
    let rows = db.list_files_by_collection(1).await.unwrap();
    assert_eq!(rows.len(), 5);
    assert!(rows.iter().all(|r| !r.rel_path_raw.contains("outside")));
}

#[tokio::test]
async fn s3_deep_scan_refreshes_unchanged() {
    // `--deep` forces refresh even when size+mtime match.
    let fx = s3_setup("bkt", "books/main", false).await;
    put(
        &fx.store,
        &fx.bucket,
        &key_of(&fx, "a.epub"),
        &sample_epub("A", "Auth", "one"),
    )
    .await;
    s3_scan(&fx).await;
    let mut opts = test_opts(&fx.cache);
    opts.deep = true;
    opts.s3_store = Some(Arc::new(fx.store.clone()) as Arc<dyn ObjectStore>);
    let r = scan_collection(&fx.db, "s3-main", &opts).await.unwrap();
    assert_eq!(r.updated, 1, "{:?}", r.warnings);
}

#[test]
fn s3_object_key_join_is_exact() {
    assert_eq!(
        lgl_s3::object_key("books/main", "a/b.epub"),
        "books/main/a/b.epub"
    );
    assert_eq!(lgl_s3::object_key("a", "x.epub"), "a/x.epub");
}

#[tokio::test]
async fn s3_unrecognized_and_ignored_stay_skipped() {
    let fx = s3_setup("bkt", "books/main", false).await;
    put(
        &fx.store,
        &fx.bucket,
        &key_of(&fx, "a.epub"),
        &sample_epub("A", "Auth", "one"),
    )
    .await;
    put(
        &fx.store,
        &fx.bucket,
        &key_of(&fx, "notes.txt"),
        &sample_epub("N", "Auth", "note"),
    )
    .await;
    put(
        &fx.store,
        &fx.bucket,
        &key_of(&fx, "a.tmp"),
        &sample_epub("T", "Auth", "tmp"),
    )
    .await;
    let mut opts = test_opts(&fx.cache);
    opts.ignore_patterns = vec!["*.tmp".to_string()];
    opts.s3_store = Some(Arc::new(fx.store.clone()) as Arc<dyn ObjectStore>);
    let r = scan_collection(&fx.db, "s3-main", &opts).await.unwrap();
    assert_eq!(r.added, 1, "{:?}", r.warnings);
    assert!(
        fx.db
            .list_files_by_collection(1)
            .await
            .unwrap()
            .iter()
            .all(|r| r.rel_path_raw == "a.epub")
    );
}
