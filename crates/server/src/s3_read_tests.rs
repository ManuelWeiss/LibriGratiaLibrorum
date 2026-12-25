//! S3 read-path contract tests (Slice 3, ADR-0004 D1/D2/D4).
//!
//! All tests are `#[cfg(feature = "s3")]` (this module is only
//! compiled with the feature) and run against a counting
//! [`lgl_s3::FakeObjectStore`] injected through the `AppState`
//! factory — never against a live bucket. Fixtures reuse
//! `test_support` / `test_library` / `test_build` (alice/bob users,
//! login cookies, real sniff bytes); only the collection + object
//! seeding is s3-specific.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use axum::Router;
use axum::http::StatusCode;
use bytes::Bytes;
use futures_core::Stream;
use lgl_core::CollectionMode;
use lgl_s3::{
    ByteRange, FakeObjectStore, InputStream, ObjectMeta, ObjectStore, ObjectStoreError,
    ObjectStream, PutOutcome,
};

use crate::app::build_router;
use crate::state::AppState;
use crate::test_build::{epub_bytes, mobi_bytes};
use crate::test_extra::assert_problem_title;
use crate::test_library::{alice_bob_cookies, seed_library_users};
use crate::test_support::*;

// ---- counting / mutating fake wrapper ----

#[derive(Debug, Default)]
struct Counts {
    stat: usize,
    get_range: usize,
    list: usize,
    put: usize,
    delete: usize,
}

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

type Mutation = Option<(String, String, Vec<u8>)>;

#[derive(Clone)]
struct CountingStore {
    inner: FakeObjectStore,
    counts: Arc<Mutex<Counts>>,
    /// One armed overwrite `(bucket, key, new_bytes)` applied right
    /// after the next successful `stat` (the version-pin probe).
    mutate_after_stat: Arc<Mutex<Mutation>>,
}

impl CountingStore {
    fn arm_mutation(&self, bucket: &str, key: &str, new_bytes: Vec<u8>) {
        *self.mutate_after_stat.lock().unwrap() =
            Some((bucket.to_string(), key.to_string(), new_bytes));
    }

    fn counts(&self) -> (usize, usize) {
        let c = self.counts.lock().unwrap();
        (c.stat, c.get_range)
    }

    fn total_calls(&self) -> usize {
        let c = self.counts.lock().unwrap();
        c.stat + c.get_range + c.list + c.put + c.delete
    }
}

#[async_trait::async_trait]
impl ObjectStore for CountingStore {
    async fn list(&self, bucket: &str, prefix: &str) -> Result<Vec<ObjectMeta>, ObjectStoreError> {
        self.counts.lock().unwrap().list += 1;
        self.inner.list(bucket, prefix).await
    }

    async fn stat(&self, bucket: &str, key: &str) -> Result<ObjectMeta, ObjectStoreError> {
        self.counts.lock().unwrap().stat += 1;
        let meta = self.inner.stat(bucket, key).await?;
        let armed = self.mutate_after_stat.lock().unwrap().take();
        if let Some((b, k, bytes)) = armed {
            let len = bytes.len() as u64;
            self.inner.put(&b, &k, input_of(bytes), len).await.unwrap();
        }
        Ok(meta)
    }

    async fn get_range(
        &self,
        bucket: &str,
        key: &str,
        range: ByteRange,
        version_id: Option<&str>,
    ) -> Result<ObjectStream, ObjectStoreError> {
        self.counts.lock().unwrap().get_range += 1;
        self.inner.get_range(bucket, key, range, version_id).await
    }

    async fn put(
        &self,
        bucket: &str,
        key: &str,
        body: InputStream,
        content_length: u64,
    ) -> Result<PutOutcome, ObjectStoreError> {
        self.counts.lock().unwrap().put += 1;
        self.inner.put(bucket, key, body, content_length).await
    }

    async fn delete(&self, bucket: &str, key: &str) -> Result<(), ObjectStoreError> {
        self.counts.lock().unwrap().delete += 1;
        self.inner.delete(bucket, key).await
    }
}

// ---- fixture ----

struct S3Fixture {
    _dir: tempfile::TempDir,
    db: lgl_storage::Db,
    app: Router,
    _alice_cookie: String,
    bob_cookie: String,
    store: CountingStore,
    fake: FakeObjectStore,
    book_uuid: String,
    file_id: i64,
    lying_uuid: String,
    lying_file_id: i64,
    alice_book_uuid: String,
    alice_file_id: i64,
}

async fn put_object(fake: &FakeObjectStore, bucket: &str, key: &str, bytes: &[u8]) {
    fake.put(bucket, key, input_of(bytes.to_vec()), bytes.len() as u64)
        .await
        .unwrap();
}

async fn s3_fixture(versioned: bool) -> S3Fixture {
    use axum::extract::connect_info::MockConnectInfo;
    use std::net::SocketAddr;

    let dir = tempfile::tempdir().unwrap();
    let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let fake = FakeObjectStore::new();
    fake.create_bucket("my-bucket");
    if versioned {
        fake.enable_versioning("my-bucket");
    }
    let store = CountingStore {
        inner: fake.clone(),
        counts: Arc::new(Mutex::new(Counts::default())),
        mutate_after_stat: Arc::new(Mutex::new(None)),
    };
    let state = AppState::with_db_roots(dir.path().to_path_buf(), db.clone(), true, vec![])
        .with_test_object_store(Arc::new(store.clone()));
    let app = build_router(state).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));

    let (alice, bob, _admin) = seed_library_users(&db).await;
    let coll = db
        .create_s3_collection(
            "s3-main",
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
    let alice_coll = db
        .create_s3_collection(
            "s3-alice",
            "my-bucket",
            "books/alice",
            None,
            None,
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(coll.id, bob.id, "read", Some("test"))
        .await
        .unwrap();
    db.grant_access(coll.id, alice.id, "read", Some("test"))
        .await
        .unwrap();
    db.grant_access(alice_coll.id, alice.id, "read", Some("test"))
        .await
        .unwrap();

    async fn add(
        db: &lgl_storage::Db,
        title: &str,
        coll_id: i64,
        rel: &str,
        bytes: &[u8],
    ) -> (String, i64) {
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
                None,
            )
            .await
            .unwrap();
        (book.uuid, file.id)
    }

    let epub = epub_bytes();
    let mobi = mobi_bytes();
    let (book_uuid, file_id) = add(&db, "S3 Bob Book", coll.id, "sub/bob.epub", &epub).await;
    put_object(&fake, "my-bucket", "books/main/sub/bob.epub", &epub).await;
    let (lying_uuid, lying_file_id) = add(&db, "S3 Lying", coll.id, "lying.epub", &mobi).await;
    put_object(&fake, "my-bucket", "books/main/lying.epub", &mobi).await;
    let (alice_book_uuid, alice_file_id) =
        add(&db, "S3 Alice Book", alice_coll.id, "alice.epub", &epub).await;
    put_object(&fake, "my-bucket", "books/alice/alice.epub", &epub).await;

    let (alice_cookie, bob_cookie) = alice_bob_cookies(app.clone()).await;
    S3Fixture {
        _dir: dir,
        db,
        app,
        _alice_cookie: alice_cookie,
        bob_cookie,
        store,
        fake,
        book_uuid,
        file_id,
        lying_uuid,
        lying_file_id,
        alice_book_uuid,
        alice_file_id,
    }
}

fn download_uri(uuid: &str, file_id: i64) -> String {
    format!("/api/v1/books/{uuid}/files/{file_id}/download")
}

fn content_uri(uuid: &str, file_id: i64) -> String {
    format!("/api/v1/books/{uuid}/files/{file_id}/content")
}

// ---- tests ----

#[tokio::test]
async fn s3_download_200_whole_and_sniffed_mime() {
    let fx = s3_fixture(false).await;
    let epub = epub_bytes();
    let (s, h, body) = get_with_cookie(
        fx.app.clone(),
        &download_uri(&fx.book_uuid, fx.file_id),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, epub);
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/epub+zip")
    );
    assert_eq!(
        h.get("content-disposition").and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"bob.epub\"")
    );
    assert_eq!(
        h.get("content-length").and_then(|v| v.to_str().ok()),
        Some(epub.len().to_string().as_str())
    );
    assert_security_headers(&h);

    // Content 200 whole-file, inline, same bytes.
    let (s, h, body) = get_with_cookie(
        fx.app.clone(),
        &content_uri(&fx.book_uuid, fx.file_id),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, epub);
    assert_eq!(
        h.get("content-disposition").and_then(|v| v.to_str().ok()),
        Some("inline")
    );
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/epub+zip")
    );

    // `.epub` name, MOBI bytes: sniffed MIME wins over extension.
    let (s, h, body) = get_with_cookie(
        fx.app.clone(),
        &download_uri(&fx.lying_uuid, fx.lying_file_id),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, mobi_bytes());
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/x-mobipocket-ebook")
    );

    // Download never honours Range: 200 whole-file, no Content-Range,
    // even with a Range header.
    let (s, h, body) = get_with_range(
        fx.app.clone(),
        &download_uri(&fx.book_uuid, fx.file_id),
        Some(&fx.bob_cookie),
        "bytes=0-9",
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, epub);
    assert!(h.get("content-range").is_none());
}

#[tokio::test]
async fn s3_content_range_single_suffix_unsatisfiable() {
    let fx = s3_fixture(false).await;
    let uri = content_uri(&fx.book_uuid, fx.file_id);
    let full = epub_bytes();
    let total = full.len() as u64;
    // Single slice.
    let (s, h, body) =
        get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=0-99").await;
    assert_eq!(s, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, full[0..100]);
    assert_eq!(
        h.get("content-range").and_then(|v| v.to_str().ok()),
        Some(format!("bytes 0-99/{total}").as_str())
    );
    assert_eq!(
        h.get("content-length").and_then(|v| v.to_str().ok()),
        Some("100")
    );
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/epub+zip")
    );
    // Suffix.
    let (s, _, body) =
        get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=-100").await;
    assert_eq!(s, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, full[1948..]);
    // Open-ended.
    let (s, _, body) =
        get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=1948-").await;
    assert_eq!(s, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, full[1948..]);
    // Oversized suffix/end clamp to whole (206, byte-parity with local).
    let (s, h, body) =
        get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=-99999").await;
    assert_eq!(s, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, full);
    assert_eq!(
        h.get("content-range").and_then(|v| v.to_str().ok()),
        Some(format!("bytes 0-2047/{total}").as_str())
    );
    // Unsatisfiable / invalid are 416 with problem body (byte-parity).
    for bad in ["bytes=2048-", "bytes=10-5", "bytes=-0", "bytes=0-10,20-30"] {
        let (s, h, b) = get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), bad).await;
        assert_eq!(s, StatusCode::RANGE_NOT_SATISFIABLE, "{bad}");
        assert_eq!(
            h.get("content-range").and_then(|v| v.to_str().ok()),
            Some("bytes */2048"),
            "{bad}"
        );
        assert_problem_title(&h, &b, "range_not_satisfiable");
    }
}

#[tokio::test]
async fn s3_invisible_404_zero_store_calls() {
    let fx = s3_fixture(false).await;
    // Reference 404: detail of a nonexistent book as bob.
    let (_, _, detail_404) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{NONEXISTENT_UUID}"),
        Some(&fx.bob_cookie),
    )
    .await;
    let cases = [
        // Bob has no grant on the alice s3 collection: its book is
        // invisible to him.
        download_uri(&fx.alice_book_uuid, fx.alice_file_id),
        content_uri(&fx.alice_book_uuid, fx.alice_file_id),
        // Nonexistent / non-numeric file ids on a visible s3 book.
        format!("/api/v1/books/{}/files/999999/download", fx.book_uuid),
        format!("/api/v1/books/{}/files/abc/content", fx.book_uuid),
        format!("/api/v1/books/{NONEXISTENT_UUID}/files/1/download"),
    ];
    for uri in &cases {
        let (s, h, b) = get_with_cookie(fx.app.clone(), uri, Some(&fx.bob_cookie)).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(b, detail_404, "{uri}: byte-identical to detail 404");
        assert!(h.get("content-disposition").is_none(), "{uri}");
    }
    // A Range on an invisible s3 file is still the identical 404
    // (401/404 outrank 416), and unauthenticated is 401.
    let denied = content_uri(&fx.alice_book_uuid, fx.alice_file_id);
    let (s, _, b) =
        get_with_range(fx.app.clone(), &denied, Some(&fx.bob_cookie), "bytes=0-9").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(b, detail_404);
    let ok = content_uri(&fx.book_uuid, fx.file_id);
    let (s, h, b) = get_with_range(fx.app.clone(), &ok, None, "bytes=0-9").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem_title(&h, &b, "unauthenticated");
    // The authz gate runs BEFORE any store call: every case above
    // made zero store operations (stat/get/list/put/delete).
    assert_eq!(
        fx.store.total_calls(),
        0,
        "invisible s3 rows must make zero store calls"
    );
}

#[tokio::test]
async fn s3_version_pinned_read_serves_stat_version() {
    let fx = s3_fixture(true).await;
    let old = epub_bytes();
    let mut new = old.clone();
    // Same length (Content-Length stays honest), different tail.
    for b in new.iter_mut().skip(2040) {
        *b = 0xCD;
    }
    // Overwrite the object between stat and get: the pinned GET must
    // still serve the stat-time version.
    fx.store
        .arm_mutation("my-bucket", "books/main/sub/bob.epub", new.clone());
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &download_uri(&fx.book_uuid, fx.file_id),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, old, "pinned read must serve the stat version");
    assert_ne!(body, new);
    let (stat, get) = fx.store.counts();
    assert_eq!(stat, 1);
    assert_eq!(get, 1, "one get_range body stream per request");
}

#[tokio::test]
async fn s3_unversioned_read_is_point_in_time_get() {
    let fx = s3_fixture(false).await;
    let old = epub_bytes();
    let mut new = old.clone();
    for b in new.iter_mut().skip(2040) {
        *b = 0xCD;
    }
    // No version to pin (unversioned bucket): the single GET is the
    // point-in-time read, so the overwrite between stat and get IS
    // what is served. This is the documented approximation of the
    // opened-snapshot invariant (see STATUS).
    fx.store
        .arm_mutation("my-bucket", "books/main/sub/bob.epub", new.clone());
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &download_uri(&fx.book_uuid, fx.file_id),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, new, "unversioned: GET-time bytes are served");
    assert_ne!(body, old);
}

#[tokio::test]
async fn s3_error_classes_mapped() {
    let fx = s3_fixture(false).await;
    let uri = download_uri(&fx.book_uuid, fx.file_id);
    let (_, _, detail_404) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{NONEXISTENT_UUID}"),
        Some(&fx.bob_cookie),
    )
    .await;
    // stat NotFound -> identical 404.
    fx.fake.inject_failure("stat", ObjectStoreError::NotFound);
    let (s, _, b) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(b, detail_404, "store NotFound is the identical 404");
    // stat Forbidden -> identical 404 (never a distinct
    // exists-but-not-allowed signal).
    fx.fake.inject_failure("stat", ObjectStoreError::Forbidden);
    let (s, _, b) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(b, detail_404, "store Forbidden is the identical 404");
    // stat Transient -> 503 file_unavailable.
    fx.fake.inject_failure(
        "stat",
        ObjectStoreError::Transient("stat: http 500".to_string()),
    );
    let (s, h, b) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert_problem_title(&h, &b, "file_unavailable");
    // stat Permanent/Other -> 503 as well.
    fx.fake.inject_failure(
        "stat",
        ObjectStoreError::Permanent("stat: http 400".to_string()),
    );
    let (s, _, _) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    // get_range Transient -> 503 (stat succeeded).
    fx.fake.inject_failure(
        "get_range",
        ObjectStoreError::Transient("get_range: http 503".to_string()),
    );
    let (s, h, b) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert_problem_title(&h, &b, "file_unavailable");
    // get_range NotFound -> identical 404.
    fx.fake
        .inject_failure("get_range", ObjectStoreError::NotFound);
    let (s, _, b) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(b, detail_404);
    // After one-shot injections are consumed, the happy path works.
    let (s, _, body) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, epub_bytes());
    let _ = &fx.db; // keep the fixture's DB alive for the whole test
}
