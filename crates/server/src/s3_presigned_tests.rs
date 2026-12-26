//! S3 presigned-download contract tests (Slice 7, ADR-0004 D1-B).
//!
//! Only compiled with the `s3` feature (D6) and run against a
//! counting [`lgl_s3::FakeObjectStore`] whose `presign_get` is a
//! deterministic stub (same observable URL shape as the SDK
//! signer — bucket/key/expiry/version/response headers — never a
//! real signature; the real signer is proven offline in `lgl-s3`
//! and live against SeaweedFS).
//!
//! The redirect branch is proven by the injectable store seam:
//! `AppState::with_test_object_store` + `with_presigned_settings`
//! replace real signing with the counting fake — never a network.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use bytes::Bytes;
use futures_core::Stream;
use lgl_core::CollectionMode;
use lgl_s3::{
    ByteRange, FakeObjectStore, InputStream, ObjectMeta, ObjectStore, ObjectStoreError,
    ObjectStream, PresignHeaders, PutOutcome,
};

use crate::app::build_router;
use crate::state::AppState;
use crate::test_build::{epub_bytes, mobi_bytes};
use crate::test_extra::assert_problem_title;
use crate::test_library::{alice_bob_cookies, seed_library_users};
use crate::test_support::*;

#[derive(Debug, Default)]
struct Counts {
    stat: usize,
    get_range: usize,
    presign: usize,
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

#[derive(Clone)]
struct CountingPresignStore {
    inner: FakeObjectStore,
    counts: Arc<Mutex<Counts>>,
}

impl CountingPresignStore {
    fn counts(&self) -> Counts {
        let c = self.counts.lock().unwrap();
        Counts {
            stat: c.stat,
            get_range: c.get_range,
            presign: c.presign,
            list: c.list,
            put: c.put,
            delete: c.delete,
        }
    }

    fn total_calls(&self) -> usize {
        let c = self.counts.lock().unwrap();
        c.stat + c.get_range + c.presign + c.list + c.put + c.delete
    }
}

#[async_trait::async_trait]
impl ObjectStore for CountingPresignStore {
    async fn list(&self, bucket: &str, prefix: &str) -> Result<Vec<ObjectMeta>, ObjectStoreError> {
        self.counts.lock().unwrap().list += 1;
        self.inner.list(bucket, prefix).await
    }

    async fn stat(&self, bucket: &str, key: &str) -> Result<ObjectMeta, ObjectStoreError> {
        self.counts.lock().unwrap().stat += 1;
        self.inner.stat(bucket, key).await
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

    async fn presign_get(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<&str>,
        headers: &PresignHeaders,
        ttl: Duration,
    ) -> Result<String, ObjectStoreError> {
        self.counts.lock().unwrap().presign += 1;
        self.inner
            .presign_get(bucket, key, version_id, headers, ttl)
            .await
    }
}

async fn put_object(fake: &FakeObjectStore, bucket: &str, key: &str, bytes: &[u8]) {
    fake.put(bucket, key, input_of(bytes.to_vec()), bytes.len() as u64)
        .await
        .unwrap();
}

struct PresignFixture {
    _dir: tempfile::TempDir,
    _db: lgl_storage::Db,
    app: Router,
    bob_cookie: String,
    store: CountingPresignStore,
    fake: FakeObjectStore,
    book_uuid: String,
    file_id: i64,
    mobi_uuid: String,
    mobi_file_id: i64,
    alice_book_uuid: String,
    alice_file_id: i64,
    coll_uuid: String,
}

async fn presign_fixture(presigned: bool, ttl: u64, versioned: bool) -> PresignFixture {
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
    let store = CountingPresignStore {
        inner: fake.clone(),
        counts: Arc::new(Mutex::new(Counts::default())),
    };
    let state = AppState::with_db_roots(dir.path().to_path_buf(), db.clone(), true, vec![])
        .with_test_object_store(Arc::new(store.clone()))
        .with_presigned_settings(presigned, ttl);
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
        format: &str,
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
                format,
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
    let (book_uuid, file_id) =
        add(&db, "Presign Bob", coll.id, "sub/bob.epub", &epub, "epub").await;
    put_object(&fake, "my-bucket", "books/main/sub/bob.epub", &epub).await;
    let (mobi_uuid, mobi_file_id) =
        add(&db, "Presign Mobi", coll.id, "reader.mobi", &mobi, "mobi").await;
    put_object(&fake, "my-bucket", "books/main/reader.mobi", &mobi).await;
    let (alice_book_uuid, alice_file_id) = add(
        &db,
        "Presign Alice",
        alice_coll.id,
        "alice.epub",
        &epub,
        "epub",
    )
    .await;
    put_object(&fake, "my-bucket", "books/alice/alice.epub", &epub).await;

    let (_alice_cookie, bob_cookie) = alice_bob_cookies(app.clone()).await;
    PresignFixture {
        _dir: dir,
        _db: db,
        app,
        bob_cookie,
        store,
        fake,
        book_uuid,
        file_id,
        mobi_uuid,
        mobi_file_id,
        alice_book_uuid,
        alice_file_id,
        coll_uuid: coll.uuid,
    }
}

fn download_uri(uuid: &str, file_id: i64) -> String {
    format!("/api/v1/books/{uuid}/files/{file_id}/download")
}

fn content_uri(uuid: &str, file_id: i64) -> String {
    format!("/api/v1/books/{uuid}/files/{file_id}/content")
}

fn location_of(headers: &axum::http::HeaderMap) -> String {
    headers
        .get("location")
        .and_then(|v| v.to_str().ok())
        .expect("302 must carry Location")
        .to_string()
}

#[test]
fn mime_for_format_covers_every_format_value() {
    // The presigned MIME is derived at issue time from the stored
    // format (content-derived at scan time). Every value the
    // `book_files.format` CHECK allows maps 1:1 to the sniff
    // output; anything else is the sniff's octet-stream fallback.
    use crate::download::mime_for_format;
    assert_eq!(mime_for_format("epub"), "application/epub+zip");
    assert_eq!(mime_for_format("mobi"), "application/x-mobipocket-ebook");
    assert_eq!(mime_for_format("azw3"), "application/x-mobipocket-ebook");
    assert_eq!(mime_for_format("pdf"), "application/octet-stream");
    assert_eq!(mime_for_format(""), "application/octet-stream");
}

#[tokio::test]
async fn presigned_download_302_shape_headers_and_ttl() {
    let fx = presign_fixture(true, 300, false).await;
    let (s, h, body) = get_with_cookie(
        fx.app.clone(),
        &download_uri(&fx.book_uuid, fx.file_id),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::FOUND);
    let location = location_of(&h);
    assert!(
        location.starts_with("https://fake-s3.test/my-bucket/books/main/sub/bob.epub?"),
        "{location}"
    );
    assert!(location.contains("X-Amz-Expires=300"), "{location}");
    assert!(
        !location.contains("versionId"),
        "{location}: unversioned mints no pin"
    );
    // Derived MIME + sanitized filename baked at sign time.
    assert!(
        location.contains("response-content-type=application%2Fepub%2Bzip"),
        "{location}"
    );
    assert!(location.contains("bob.epub"), "{location}");
    // S3 serves the bytes: lgl answers with an empty 302 body.
    assert!(body.is_empty(), "302 carries no bytes");
    // Zero egress: no body GET, exactly one stat + one sign.
    let counts = fx.store.counts();
    assert_eq!(counts.stat, 1);
    assert_eq!(counts.presign, 1);
    assert_eq!(counts.get_range, 0, "redirect mints no body GET");
    assert_security_headers(&h);

    // MOBI derives the mobipocket MIME the sniff would give.
    let (s, h, _) = get_with_cookie(
        fx.app.clone(),
        &download_uri(&fx.mobi_uuid, fx.mobi_file_id),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::FOUND);
    let location = location_of(&h);
    assert!(
        location.contains("response-content-type=application%2Fx-mobipocket-ebook"),
        "{location}"
    );
}

#[tokio::test]
async fn presigned_download_ttl_is_configurable() {
    let fx = presign_fixture(true, 600, false).await;
    let (s, h, _) = get_with_cookie(
        fx.app.clone(),
        &download_uri(&fx.book_uuid, fx.file_id),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::FOUND);
    assert!(location_of(&h).contains("X-Amz-Expires=600"));
}

#[tokio::test]
async fn presigned_download_pins_stat_version() {
    let fx = presign_fixture(true, 300, true).await;
    let (s, h, _) = get_with_cookie(
        fx.app.clone(),
        &download_uri(&fx.book_uuid, fx.file_id),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::FOUND);
    let location = location_of(&h);
    assert!(location.contains("versionId=v"), "{location}");
}

#[tokio::test]
async fn presigned_off_stays_on_the_proxy_path() {
    let fx = presign_fixture(false, 300, false).await;
    let epub = epub_bytes();
    let (s, h, body) = get_with_cookie(
        fx.app.clone(),
        &download_uri(&fx.book_uuid, fx.file_id),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, epub);
    assert!(h.get("location").is_none(), "proxy never redirects");
    assert_eq!(fx.store.counts().get_range, 1);
    assert_eq!(fx.store.counts().presign, 0);
}

#[tokio::test]
async fn presigned_range_validated_before_redirect() {
    let fx = presign_fixture(true, 300, false).await;
    let uri = download_uri(&fx.book_uuid, fx.file_id);
    // Valid suffix rides to S3: lgl answers 302, never 206 itself.
    let (s, h, body) =
        get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=-100").await;
    assert_eq!(s, StatusCode::FOUND);
    assert!(location_of(&h).starts_with("https://fake-s3.test/"));
    assert!(body.is_empty());
    assert_eq!(fx.store.counts().presign, 1);
    assert_eq!(fx.store.counts().get_range, 0);
    // Valid open-ended also redirects.
    let (s, _, _) = get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=10-").await;
    assert_eq!(s, StatusCode::FOUND);
    // Invalid / unsatisfiable / multi-range: lgl 416s before minting,
    // with the same problem body the content proxy produces.
    for bad in ["bytes=999999-", "bytes=10-5", "bytes=-0", "bytes=0-9,20-30"] {
        let before = fx.store.counts();
        let (s, h, b) = get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), bad).await;
        assert_eq!(s, StatusCode::RANGE_NOT_SATISFIABLE, "{bad}");
        assert_eq!(
            h.get("content-range").and_then(|v| v.to_str().ok()),
            Some("bytes */2048"),
            "{bad}"
        );
        assert_problem_title(&h, &b, "range_not_satisfiable");
        assert!(h.get("location").is_none(), "{bad}");
        let after = fx.store.counts();
        assert_eq!(after.presign, before.presign, "{bad}: no URL minted");
        assert_eq!(after.get_range, before.get_range, "{bad}: no body GET");
    }
}

#[tokio::test]
async fn presigned_invisible_404_zero_store_calls() {
    let fx = presign_fixture(true, 300, false).await;
    let (_, _, detail_404) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{NONEXISTENT_UUID}"),
        Some(&fx.bob_cookie),
    )
    .await;
    let cases = [
        download_uri(&fx.alice_book_uuid, fx.alice_file_id),
        format!("/api/v1/books/{}/files/999999/download", fx.book_uuid),
        format!("/api/v1/books/{}/files/abc/download", fx.book_uuid),
    ];
    for uri in &cases {
        let (s, h, b) = get_with_cookie(fx.app.clone(), uri, Some(&fx.bob_cookie)).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(b, detail_404, "{uri}: byte-identical to detail 404");
        assert!(h.get("location").is_none(), "{uri}: NO redirect");
    }
    assert_eq!(
        fx.store.total_calls(),
        0,
        "authz runs before ANY store call, incl. sign"
    );
}

#[tokio::test]
async fn presigned_sign_failure_is_503_without_leaking_the_url() {
    let fx = presign_fixture(true, 300, false).await;
    fx.fake.inject_failure(
        "presign_get",
        ObjectStoreError::Transient("presign_get: http 500".to_string()),
    );
    let (s, h, b) = get_with_cookie(
        fx.app.clone(),
        &download_uri(&fx.book_uuid, fx.file_id),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert_problem_title(&h, &b, "file_unavailable");
    assert!(h.get("location").is_none());
    let text = String::from_utf8_lossy(&b);
    assert!(!text.contains("fake-s3"), "error body carries no URL");
    assert!(
        !text.contains("fake-signature"),
        "error body carries no signature"
    );
}

#[tokio::test]
async fn presigned_content_never_redirects() {
    // The inline reader path needs same-origin bytes and its
    // sandboxed headers — it stays proxied even with the opt-in on.
    let fx = presign_fixture(true, 300, false).await;
    let uri = content_uri(&fx.book_uuid, fx.file_id);
    let (s, h, body) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, epub_bytes());
    assert!(h.get("location").is_none(), "content never redirects");
    assert_eq!(fx.store.counts().get_range, 1, "content still proxied");
    assert_eq!(fx.store.counts().presign, 0);
    let (s, h, body) =
        get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=0-99").await;
    assert_eq!(s, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, epub_bytes()[0..100]);
    assert!(h.get("location").is_none());
}

#[tokio::test]
async fn presigned_local_never_redirects() {
    use axum::extract::connect_info::MockConnectInfo;
    use std::net::SocketAddr;

    let dir = tempfile::tempdir().unwrap();
    let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let fake = FakeObjectStore::new();
    let store = CountingPresignStore {
        inner: fake,
        counts: Arc::new(Mutex::new(Counts::default())),
    };
    let state = AppState::with_db_roots(dir.path().to_path_buf(), db.clone(), true, vec![])
        .with_test_object_store(Arc::new(store.clone()))
        .with_presigned_settings(true, 300);
    let app = build_router(state).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    let (_alice, bob, _admin) = seed_library_users(&db).await;
    let root = dir.path().join("libs");
    std::fs::create_dir_all(&root).unwrap();
    let coll = db
        .create_collection(
            "local",
            root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(coll.id, bob.id, "read", Some("test"))
        .await
        .unwrap();
    let bytes = epub_bytes();
    let book = db
        .insert_book("Local", "local", None, None, None, None, None)
        .await
        .unwrap();
    let file = db
        .insert_file(
            book.id,
            coll.id,
            "bob.epub",
            "bob.epub",
            "epub",
            bytes.len() as i64,
            1,
            "fp-local",
            None,
        )
        .await
        .unwrap();
    std::fs::write(root.join("bob.epub"), &bytes).unwrap();
    let (_alice_cookie, bob_cookie) = alice_bob_cookies(app.clone()).await;
    let uri = download_uri(&book.uuid, file.id);
    let (s, h, body) = get_with_cookie(app, &uri, Some(&bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, bytes);
    assert!(h.get("location").is_none(), "local NEVER redirects");
}

#[tokio::test]
async fn presigned_opds_link_keeps_pointing_at_the_api() {
    // OPDS acquisition links point at the download route, which
    // redirects — no separate presign path exists in the feed.
    let fx = presign_fixture(true, 300, false).await;
    let uri = format!("/opds/collections/{}", fx.coll_uuid);
    let (s, _, body) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let feed = String::from_utf8_lossy(&body);
    assert!(
        feed.contains(&format!(
            "/api/v1/books/{}/files/{}/download",
            fx.book_uuid, fx.file_id
        )),
        "feed links at the API download route: {feed}"
    );
    assert!(
        !feed.contains("fake-s3.test"),
        "feed never embeds a presigned URL: {feed}"
    );
}
