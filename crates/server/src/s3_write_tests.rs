//! S3 write-path tests (Slice 5, ADR-0004): uploads + physical
//! move/copy across local and s3 collections.
//!
//! Only compiled with the `s3` feature (ADR D6); every test runs
//! against a [`FakeObjectStore`] injected through the `AppState`
//! factory (HTTP side) and the `ServerHandler` factory (job side)
//! — never against a live bucket. Fixtures reuse `test_support` /
//! `test_library` / `test_build` (alice user, real sniff bytes);
//! only the collection + object seeding is s3-specific.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{StatusCode, header};
use bytes::Bytes;
use futures_core::Stream;
use lgl_core::CollectionMode;
use lgl_s3::{
    ByteRange, FakeObjectStore, InputStream, ObjectMeta, ObjectStore, ObjectStoreError,
    ObjectStream, PutOutcome,
};
use std::pin::Pin;
use std::task::{Context, Poll};
use tower::ServiceExt;

use crate::app::build_router;
use crate::state::AppState;
use crate::test_build::{epub_bytes, real_epub_bytes};
use crate::test_library::{alice_bob_cookies, seed_library_users};

const BOUNDARY: &str = "----lglboundary1234";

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

async fn put_object(fake: &FakeObjectStore, bucket: &str, key: &str, bytes: &[u8]) {
    fake.put(bucket, key, input_of(bytes.to_vec()), bytes.len() as u64)
        .await
        .unwrap();
}

async fn fetch_object(fake: &FakeObjectStore, bucket: &str, key: &str) -> Vec<u8> {
    use std::future::poll_fn;
    let mut stream = fake
        .get_range(bucket, key, ByteRange::Whole, None)
        .await
        .unwrap();
    let mut out = Vec::new();
    loop {
        match poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
            Some(Ok(chunk)) => out.extend_from_slice(&chunk),
            Some(Err(e)) => panic!("get_range failed: {e:?}"),
            None => break,
        }
    }
    out
}

// ---- counting write wrapper ----

#[derive(Debug, Default, Clone, Copy)]
struct Counts {
    stat: usize,
    get_range: usize,
    list: usize,
    put: usize,
    put_if_absent: usize,
    delete: usize,
}

#[derive(Clone)]
struct CountingWriteStore {
    inner: FakeObjectStore,
    counts: Arc<Mutex<Counts>>,
}

impl CountingWriteStore {
    fn counts(&self) -> Counts {
        *self.counts.lock().unwrap()
    }
}

#[async_trait::async_trait]
impl ObjectStore for CountingWriteStore {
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

    async fn put_if_absent(
        &self,
        bucket: &str,
        key: &str,
        body: InputStream,
        content_length: u64,
    ) -> Result<PutOutcome, ObjectStoreError> {
        self.counts.lock().unwrap().put_if_absent += 1;
        self.inner
            .put_if_absent(bucket, key, body, content_length)
            .await
    }

    async fn delete(&self, bucket: &str, key: &str) -> Result<(), ObjectStoreError> {
        self.counts.lock().unwrap().delete += 1;
        self.inner.delete(bucket, key).await
    }
}

// ---- fixture ----

struct WriteFx {
    _dir: tempfile::TempDir,
    db: lgl_storage::Db,
    app: Router,
    alice_cookie: String,
    fake: FakeObjectStore,
    store: CountingWriteStore,
    local_root: std::path::PathBuf,
    s3_coll_id: i64,
    s3_two_coll_id: i64,
    local_coll_id: i64,
    local_dst_id: i64,
    book_uuid: String,
    book_bytes: Vec<u8>,
    book_hash: String,
}

async fn write_fixture() -> WriteFx {
    let dir = tempfile::tempdir().unwrap();
    let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let fake = FakeObjectStore::new();
    fake.create_bucket("my-bucket");
    let store = CountingWriteStore {
        inner: fake.clone(),
        counts: Arc::new(Mutex::new(Counts::default())),
    };
    let store_dyn: Arc<dyn ObjectStore> = Arc::new(store.clone());
    let state = AppState::with_db_roots(dir.path().to_path_buf(), db.clone(), true, vec![])
        .with_upload_limits(u64::MAX, Some("s3-target".to_string()))
        .with_test_object_store(store_dyn);
    let app = build_router(state).layer(MockConnectInfo(std::net::SocketAddr::from((
        [127, 0, 0, 1],
        40000,
    ))));

    let (alice, _bob, _admin) = seed_library_users(&db).await;

    let local_root = dir.path().join("local-src");
    std::fs::create_dir_all(local_root.join("sub")).unwrap();
    let local_coll = db
        .create_collection(
            "local-src",
            local_root.to_str().unwrap(),
            CollectionMode::Managed,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(local_coll.id, alice.id, "write", Some("test"))
        .await
        .unwrap();

    let dst_root = dir.path().join("local-dst");
    std::fs::create_dir_all(&dst_root).unwrap();
    let dst_coll = db
        .create_collection(
            "local-dst",
            dst_root.to_str().unwrap(),
            CollectionMode::Managed,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(dst_coll.id, alice.id, "write", Some("test"))
        .await
        .unwrap();

    let s3_coll = db
        .create_s3_collection(
            "s3-target",
            "my-bucket",
            "books/main",
            None,
            None,
            CollectionMode::Managed,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(s3_coll.id, alice.id, "write", Some("test"))
        .await
        .unwrap();
    let s3_two = db
        .create_s3_collection(
            "s3-two",
            "my-bucket",
            "books/two",
            None,
            None,
            CollectionMode::Managed,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(s3_two.id, alice.id, "write", Some("test"))
        .await
        .unwrap();

    let bytes = epub_bytes();
    let hash = blake3::hash(&bytes).to_hex().to_string();
    let book = db
        .insert_book("Mover", "mover", None, None, None, None, None)
        .await
        .unwrap();
    db.insert_file(
        book.id,
        local_coll.id,
        "sub/book.epub",
        "sub/book.epub",
        "epub",
        bytes.len() as i64,
        1,
        "fp-mover",
        Some(&hash),
    )
    .await
    .unwrap();
    std::fs::write(local_root.join("sub/book.epub"), &bytes).unwrap();

    let (alice_cookie, _bob_cookie) = alice_bob_cookies(app.clone()).await;
    WriteFx {
        _dir: dir,
        db,
        app,
        alice_cookie,
        fake,
        store,
        local_root,
        s3_coll_id: s3_coll.id,
        s3_two_coll_id: s3_two.id,
        local_coll_id: local_coll.id,
        local_dst_id: dst_coll.id,
        book_uuid: book.uuid,
        book_bytes: bytes,
        book_hash: hash,
    }
}

async fn run_move_job(
    db: &lgl_storage::Db,
    data_dir: &std::path::Path,
    store: Arc<dyn ObjectStore>,
) {
    let factory = crate::object_store::ObjectStoreFactory::new(lgl_s3::StoreConfig::default())
        .with_test_store(store);
    let handler = crate::worker::ServerHandler {
        db: db.clone(),
        data_dir: data_dir.to_path_buf(),
        embedder: None,
        object_store_factory: Arc::new(factory),
    };
    let worker = lgl_jobs::Worker::new(db.clone(), vec!["move_files".to_string()], 60, handler);
    worker.run_until_idle().await.unwrap();
}

fn job_store(fx: &WriteFx) -> Arc<dyn ObjectStore> {
    Arc::new(fx.store.clone())
}

async fn move_202(fx: &WriteFx, mode: &str, dest: &str, books: &[String]) -> serde_json::Value {
    let body = serde_json::json!({"book_uuids": books, "dest_collection": dest, "mode": mode});
    let (s, v) = crate::test_build::post_json_value(
        fx.app.clone(),
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        &body,
    )
    .await;
    assert_eq!(s, StatusCode::ACCEPTED, "move request: {v}");
    v
}

fn multipart_body(filename: &str, bytes: &[u8]) -> Vec<u8> {
    let header = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    );
    let mut body = header.into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    body
}

async fn upload(
    app: Router,
    cookie: Option<&str>,
    filename: &str,
    bytes: &[u8],
) -> (StatusCode, Vec<u8>) {
    let mut req = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/uploads")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        );
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
    }
    let res = app
        .oneshot(
            req.body(Body::from(multipart_body(filename, bytes)))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let body = to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, body)
}

#[tokio::test]
async fn upload_into_s3_destination_imports() {
    let fx = write_fixture().await;
    let bytes = real_epub_bytes("S3 Upload", "Alice");
    let (s, body) = upload(fx.app.clone(), Some(&fx.alice_cookie), "Novel.epub", &bytes).await;
    assert_eq!(
        s,
        StatusCode::CREATED,
        "upload: {}",
        String::from_utf8_lossy(&body)
    );
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["deduplicated"], serde_json::json!(false));
    let listing = fx.fake.list("my-bucket", "books/main").await.unwrap();
    assert_eq!(listing.len(), 1, "exactly one object landed");
    let stored = fetch_object(&fx.fake, "my-bucket", &listing[0].key).await;
    assert_eq!(stored, bytes, "stored bytes identical to upload");
    let rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM book_files WHERE collection_id = ? AND status = 'present'",
    )
    .bind(fx.s3_coll_id)
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(rows, 1, "file row committed present");
}

#[tokio::test]
async fn physical_move_local_into_s3_verifies_then_rehomes() {
    let fx = write_fixture().await;
    let v = move_202(
        &fx,
        "physical",
        "s3-target",
        std::slice::from_ref(&fx.book_uuid),
    )
    .await;
    let job_id = v["job_id"].as_i64().unwrap();
    run_move_job(&fx.db, fx._dir.path(), job_store(&fx)).await;
    let job = fx.db.get_job(job_id).await.unwrap();
    assert_eq!(job.state, "done", "move job failed: {job:?}");
    assert!(
        !fx.local_root.join("sub/book.epub").exists(),
        "source deleted after commit"
    );
    let listing = fx.fake.list("my-bucket", "books/main").await.unwrap();
    assert_eq!(listing.len(), 1);
    let stored = fetch_object(&fx.fake, "my-bucket", &listing[0].key).await;
    assert_eq!(stored, fx.book_bytes);
    assert_eq!(blake3::hash(&stored).to_hex().to_string(), fx.book_hash);
}

#[tokio::test]
async fn physical_move_s3_into_local_verifies_then_deletes_object() {
    let fx = write_fixture().await;
    // Seed the s3 side: object + file row for the same book,
    // relocating the local row by hand (simulates a previously
    // scanned s3 collection).
    put_object(
        &fx.fake,
        "my-bucket",
        "books/main/sub/book.epub",
        &fx.book_bytes,
    )
    .await;
    fx.db
        .insert_file(
            fx.db.get_book_by_uuid(&fx.book_uuid).await.unwrap().id,
            fx.s3_coll_id,
            "sub/book.epub",
            "sub/book.epub",
            "epub",
            fx.book_bytes.len() as i64,
            1,
            "fp-mover",
            Some(&fx.book_hash),
        )
        .await
        .unwrap();
    // Remove the local row + file so the s3 row is the only copy.
    sqlx::query("DELETE FROM book_files WHERE collection_id = ?")
        .bind(fx.local_coll_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    std::fs::remove_file(fx.local_root.join("sub/book.epub")).unwrap();
    let v = move_202(
        &fx,
        "physical",
        "local-dst",
        std::slice::from_ref(&fx.book_uuid),
    )
    .await;
    let job_id = v["job_id"].as_i64().unwrap();
    run_move_job(&fx.db, fx._dir.path(), job_store(&fx)).await;
    let job = fx.db.get_job(job_id).await.unwrap();
    assert_eq!(job.state, "done", "move job failed: {job:?}");
    let dest_root = fx._dir.path().join("local-dst");
    let landed = std::fs::read(dest_root.join("sub/book.epub")).unwrap();
    assert_eq!(landed, fx.book_bytes);
    let gone = fx.fake.stat("my-bucket", "books/main/sub/book.epub").await;
    assert!(
        matches!(gone, Err(ObjectStoreError::NotFound)),
        "object deleted after commit"
    );
}

#[tokio::test]
async fn upload_dedupe_by_hash_rewrites_nothing() {
    let fx = write_fixture().await;
    let bytes = real_epub_bytes("S3 Upload", "Alice");
    let (s1, b1) = upload(fx.app.clone(), Some(&fx.alice_cookie), "Novel.epub", &bytes).await;
    assert_eq!(
        s1,
        StatusCode::CREATED,
        "first upload: {}",
        String::from_utf8_lossy(&b1)
    );
    let v1: serde_json::Value = serde_json::from_slice(&b1).unwrap();
    let after_first = fx.store.counts();
    let (s2, b2) = upload(fx.app.clone(), Some(&fx.alice_cookie), "Novel.epub", &bytes).await;
    assert_eq!(
        s2,
        StatusCode::CREATED,
        "dedupe upload: {}",
        String::from_utf8_lossy(&b2)
    );
    let v2: serde_json::Value = serde_json::from_slice(&b2).unwrap();
    assert_eq!(v2["deduplicated"], serde_json::json!(true));
    assert_eq!(
        v1["file_id"], v2["file_id"],
        "dedupe returns the existing file id"
    );
    let after_second = fx.store.counts();
    assert_eq!(
        after_second.put + after_second.put_if_absent,
        after_first.put + after_first.put_if_absent,
        "a deduped upload writes no object bytes (no rewrite)"
    );
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_files WHERE collection_id = ?")
        .bind(fx.s3_coll_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(rows, 1, "one file row in the destination");
}

#[tokio::test]
async fn upload_retry_keeps_preexisting_object_without_row() {
    let fx = write_fixture().await;
    let bytes = real_epub_bytes("S3 Upload", "Alice");
    // Simulate a crashed first run: the object already landed
    // but the row never committed.
    let content_hash = blake3::hash(&bytes).to_hex().to_string();
    let stem = crate::upload_validate::sanitize_stem(Some("Novel.epub"), &content_hash);
    let rel = crate::upload_validate::dest_rel_path(&stem, lgl_core::FileFormat::Epub);
    let key = lgl_s3::object_key("books/main", &rel);
    put_object(&fx.fake, "my-bucket", &key, &bytes).await;
    let before = fx.store.counts();
    let (s, b) = upload(fx.app.clone(), Some(&fx.alice_cookie), "Novel.epub", &bytes).await;
    assert_eq!(
        s,
        StatusCode::CREATED,
        "retry: {}",
        String::from_utf8_lossy(&b)
    );
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(
        v["deduplicated"],
        serde_json::json!(false),
        "fresh row, fresh book"
    );
    let after = fx.store.counts();
    assert_eq!(
        after.put + after.put_if_absent,
        before.put + before.put_if_absent,
        "identical object already at the key: keep, no rewrite"
    );
    // The row sits at exactly that name (no `-1` suffix).
    let row: String =
        sqlx::query_scalar("SELECT rel_path_raw FROM book_files WHERE collection_id = ?")
            .bind(fx.s3_coll_id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    assert_eq!(row, rel);
    let stored = fetch_object(&fx.fake, "my-bucket", &key).await;
    assert_eq!(stored, bytes);
}

#[tokio::test]
async fn upload_put_failure_is_500_with_no_row_and_no_object() {
    let fx = write_fixture().await;
    let bytes = real_epub_bytes("S3 Upload", "Alice");
    // The default fake has conditional puts unsupported, so the
    // write path uses plain `put`: fail that op once.
    fx.fake.inject_failure(
        "put",
        ObjectStoreError::Transient("put: http 500".to_string()),
    );
    let (s, b) = upload(fx.app.clone(), Some(&fx.alice_cookie), "Novel.epub", &bytes).await;
    assert_eq!(
        s,
        StatusCode::INTERNAL_SERVER_ERROR,
        "put failure: {}",
        String::from_utf8_lossy(&b)
    );
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_files")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(rows, 1, "only the fixture's own file row exists");
    let keys: Vec<String> = fx
        .fake
        .list("my-bucket", "books/")
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.key)
        .collect();
    assert!(
        keys.is_empty(),
        "a failed upload leaves no object: {keys:?}"
    );
    // Quarantine file handled exactly as the local path: removed.
    let qdir = fx._dir.path().join("quarantine");
    if qdir.exists() {
        let leftovers: Vec<_> = std::fs::read_dir(&qdir).unwrap().collect();
        assert!(leftovers.is_empty(), "quarantine is empty: {leftovers:?}");
    }
}

#[tokio::test]
async fn upload_verify_failure_deletes_the_landed_object() {
    let fx = write_fixture().await;
    let bytes = real_epub_bytes("S3 Upload", "Alice");
    // The first `get_range` after the put is the destination
    // re-hash verify: fail it. The upload must delete the object
    // it just landed (never commit a row over unverified bytes).
    fx.fake.inject_failure(
        "get_range",
        ObjectStoreError::Transient("get_range: http 503".to_string()),
    );
    let (s, b) = upload(fx.app.clone(), Some(&fx.alice_cookie), "Novel.epub", &bytes).await;
    assert_eq!(
        s,
        StatusCode::INTERNAL_SERVER_ERROR,
        "verify failure: {}",
        String::from_utf8_lossy(&b)
    );
    let keys: Vec<String> = fx
        .fake
        .list("my-bucket", "books/")
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.key)
        .collect();
    assert!(
        keys.is_empty(),
        "verify failure deletes our partial object: {keys:?}"
    );
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_files WHERE collection_id = ?")
        .bind(fx.s3_coll_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(rows, 0, "no row was committed over unverified bytes");
}

#[tokio::test]
async fn upload_probe_both_ways_selects_the_put_kind() {
    // Conditional-capable store: the one-time probe reports
    // true and the real upload uses `put_if_absent`. Probe cost
    // is included in the counts (2 probe puts + 1 real).
    let fx = write_fixture().await;
    fx.fake.set_conditional_put_supported(true);
    let bytes = real_epub_bytes("S3 Upload", "Alice");
    let (s, b) = upload(fx.app.clone(), Some(&fx.alice_cookie), "Novel.epub", &bytes).await;
    assert_eq!(
        s,
        StatusCode::CREATED,
        "conditional upload: {}",
        String::from_utf8_lossy(&b)
    );
    let counts = fx.store.counts();
    assert_eq!(
        counts.put_if_absent, 3,
        "2 probe puts + 1 conditional put: {counts:?}"
    );
    assert_eq!(
        counts.put, 0,
        "no plain put when conditional writes hold: {counts:?}"
    );

    // Default fake (header-ignoring backend): the probe reports
    // false and the real upload uses plain `put`.
    let fx = write_fixture().await;
    let bytes = real_epub_bytes("S3 Upload", "Alice");
    let (s, b) = upload(fx.app.clone(), Some(&fx.alice_cookie), "Novel.epub", &bytes).await;
    assert_eq!(
        s,
        StatusCode::CREATED,
        "fallback upload: {}",
        String::from_utf8_lossy(&b)
    );
    let counts = fx.store.counts();
    assert_eq!(
        counts.put_if_absent, 2,
        "probe only (2 puts, header ignored): {counts:?}"
    );
    assert_eq!(counts.put, 1, "fallback plain put: {counts:?}");
}

#[tokio::test]
async fn physical_move_into_s3_then_scan_converges() {
    let fx = write_fixture().await;
    let v = move_202(
        &fx,
        "physical",
        "s3-target",
        std::slice::from_ref(&fx.book_uuid),
    )
    .await;
    let job_id = v["job_id"].as_i64().unwrap();
    run_move_job(&fx.db, fx._dir.path(), job_store(&fx)).await;
    let job = fx.db.get_job(job_id).await.unwrap();
    assert_eq!(job.state, "done", "move job failed: {job:?}");
    // A scan of the s3 collection sees the moved row exactly at
    // its path with identical fingerprint/hash/size: nothing
    // added, nothing updated — the write path's row values are
    // byte-compatible with the scanner's construction.
    let opts = lgl_scanner::ScanOptions {
        deep: false,
        cache_dir: fx._dir.path().join("cache"),
        s3_store: Some(Arc::new(fx.fake.clone()) as Arc<dyn ObjectStore>),
        ..Default::default()
    };
    let rep = lgl_scanner::scan_collection(&fx.db, "s3-target", &opts)
        .await
        .unwrap();
    assert!(
        matches!(
            rep.outcome,
            lgl_scanner::ScanOutcome::Completed | lgl_scanner::ScanOutcome::CompletedWithWarnings
        ),
        "scan outcome: {:?}",
        rep.outcome
    );
    assert_eq!(rep.added, 0, "scan added: {rep:?}");
    assert_eq!(rep.updated, 0, "scan updated: {rep:?}");
}

#[tokio::test]
async fn physical_move_s3_to_s3_moves_the_object() {
    let fx = write_fixture().await;
    put_object(
        &fx.fake,
        "my-bucket",
        "books/main/sub/book.epub",
        &fx.book_bytes,
    )
    .await;
    let book_id = fx.db.get_book_by_uuid(&fx.book_uuid).await.unwrap().id;
    fx.db
        .insert_file(
            book_id,
            fx.s3_coll_id,
            "sub/book.epub",
            "sub/book.epub",
            "epub",
            fx.book_bytes.len() as i64,
            1,
            "fp-mover",
            Some(&fx.book_hash),
        )
        .await
        .unwrap();
    // Relocate the local row + file so the s3 row is the copy.
    sqlx::query("DELETE FROM book_files WHERE collection_id = ?")
        .bind(fx.local_coll_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    std::fs::remove_file(fx.local_root.join("sub/book.epub")).unwrap();
    let v = move_202(
        &fx,
        "physical",
        "s3-two",
        std::slice::from_ref(&fx.book_uuid),
    )
    .await;
    let job_id = v["job_id"].as_i64().unwrap();
    run_move_job(&fx.db, fx._dir.path(), job_store(&fx)).await;
    let job = fx.db.get_job(job_id).await.unwrap();
    assert_eq!(job.state, "done", "move job failed: {job:?}");
    let gone = fx.fake.stat("my-bucket", "books/main/sub/book.epub").await;
    assert!(
        matches!(gone, Err(ObjectStoreError::NotFound)),
        "source object deleted after commit"
    );
    let stored = fetch_object(&fx.fake, "my-bucket", "books/two/sub/book.epub").await;
    assert_eq!(stored, fx.book_bytes);
    let row_coll: i64 =
        sqlx::query_scalar("SELECT collection_id FROM book_files WHERE book_id = ?")
            .bind(book_id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    assert_eq!(row_coll, fx.s3_two_coll_id);
}

#[tokio::test]
async fn failed_put_into_s3_leaves_source_and_destination_clean() {
    let fx = write_fixture().await;
    // Fail the write half: the plain `put` (fallback-mode fake).
    fx.fake.inject_failure(
        "put",
        ObjectStoreError::Transient("put: http 500".to_string()),
    );
    let v = move_202(
        &fx,
        "physical",
        "s3-target",
        std::slice::from_ref(&fx.book_uuid),
    )
    .await;
    let job_id = v["job_id"].as_i64().unwrap();
    run_move_job(&fx.db, fx._dir.path(), job_store(&fx)).await;
    let job = fx.db.get_job(job_id).await.unwrap();
    assert_ne!(job.state, "done", "job must fail: {job:?}");
    // The source stays authoritative: bytes and row untouched.
    let still = std::fs::read(fx.local_root.join("sub/book.epub")).unwrap();
    assert_eq!(still, fx.book_bytes);
    assert_eq!(blake3::hash(&still).to_hex().to_string(), fx.book_hash);
    let row_coll: i64 =
        sqlx::query_scalar("SELECT collection_id FROM book_files WHERE book_id = ?")
            .bind(fx.db.get_book_by_uuid(&fx.book_uuid).await.unwrap().id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    assert_eq!(row_coll, fx.local_coll_id, "row stays in the source");
    let keys: Vec<String> = fx
        .fake
        .list("my-bucket", "books/")
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.key)
        .collect();
    assert!(
        keys.is_empty(),
        "no destination object left behind: {keys:?}"
    );
}

#[tokio::test]
async fn different_bytes_at_destination_never_overwritten() {
    let fx = write_fixture().await;
    // A stray object with different bytes at the destination key
    // (no row). The job must refuse, never overwrite it.
    let mut stray = fx.book_bytes.clone();
    stray.extend_from_slice(b"stray");
    put_object(&fx.fake, "my-bucket", "books/main/sub/book.epub", &stray).await;
    let v = move_202(
        &fx,
        "copy",
        "s3-target",
        std::slice::from_ref(&fx.book_uuid),
    )
    .await;
    let job_id = v["job_id"].as_i64().unwrap();
    run_move_job(&fx.db, fx._dir.path(), job_store(&fx)).await;
    let job = fx.db.get_job(job_id).await.unwrap();
    assert_ne!(
        job.state, "done",
        "different bytes at dest must refuse: {job:?}"
    );
    let still = fetch_object(&fx.fake, "my-bucket", "books/main/sub/book.epub").await;
    assert_eq!(
        still, stray,
        "the pre-existing object is byte-identical (never clobbered)"
    );
    let still_src = std::fs::read(fx.local_root.join("sub/book.epub")).unwrap();
    assert_eq!(still_src, fx.book_bytes, "source untouched");
}

#[tokio::test]
async fn retry_idempotent_copy_into_s3_keeps_without_rewrite() {
    let fx = write_fixture().await;
    let before = fx.store.counts();
    let v = move_202(
        &fx,
        "copy",
        "s3-target",
        std::slice::from_ref(&fx.book_uuid),
    )
    .await;
    let job_id = v["job_id"].as_i64().unwrap();
    run_move_job(&fx.db, fx._dir.path(), job_store(&fx)).await;
    let job = fx.db.get_job(job_id).await.unwrap();
    assert_eq!(job.state, "done", "first copy: {job:?}");
    let after_first = fx.store.counts();
    assert!(
        after_first.put + after_first.put_if_absent > before.put + before.put_if_absent,
        "the first copy writes exactly once"
    );
    // A retry (same book, still in source) finds the identical
    // destination: keep, no rewrite, no duplicate row.
    let v2 = move_202(
        &fx,
        "copy",
        "s3-target",
        std::slice::from_ref(&fx.book_uuid),
    )
    .await;
    let job_id = v2["job_id"].as_i64().unwrap();
    run_move_job(&fx.db, fx._dir.path(), job_store(&fx)).await;
    let job = fx.db.get_job(job_id).await.unwrap();
    assert_eq!(job.state, "done", "retried copy: {job:?}");
    let after_second = fx.store.counts();
    assert_eq!(
        after_second.put + after_second.put_if_absent,
        after_first.put + after_first.put_if_absent,
        "the retry writes no object bytes"
    );
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM book_files WHERE collection_id = ?")
        .bind(fx.s3_coll_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(rows, 1, "exactly one destination row (copy dedupe)");
    let stored = fetch_object(&fx.fake, "my-bucket", "books/main/sub/book.epub").await;
    assert_eq!(stored, fx.book_bytes);
}

#[tokio::test]
async fn transfer_local_to_s3_verifies_preplaced_bytes() {
    let fx = write_fixture().await;
    // The bytes already sit under the s3 destination prefix
    // (overlap): transfer re-homes the row without copying.
    put_object(
        &fx.fake,
        "my-bucket",
        "books/main/sub/book.epub",
        &fx.book_bytes,
    )
    .await;
    let before = fx.store.counts();
    let v = move_202(
        &fx,
        "transfer",
        "s3-target",
        std::slice::from_ref(&fx.book_uuid),
    )
    .await;
    let job_id = v["job_id"].as_i64().unwrap();
    run_move_job(&fx.db, fx._dir.path(), job_store(&fx)).await;
    let job = fx.db.get_job(job_id).await.unwrap();
    assert_eq!(job.state, "done", "transfer: {job:?}");
    let after = fx.store.counts();
    assert_eq!(
        after.put + after.put_if_absent,
        before.put + before.put_if_absent,
        "transfer copies no bytes (verification only)"
    );
    let row_coll: i64 =
        sqlx::query_scalar("SELECT collection_id FROM book_files WHERE book_id = ?")
            .bind(fx.db.get_book_by_uuid(&fx.book_uuid).await.unwrap().id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    assert_eq!(row_coll, fx.s3_coll_id);
    // Negative: without the object at the destination prefix
    // the request is 422 and enqueues nothing.
    fx.fake
        .delete("my-bucket", "books/main/sub/book.epub")
        .await
        .unwrap();
    let body = serde_json::json!({"book_uuids": [fx.book_uuid.clone()], "dest_collection": "s3-two", "mode": "transfer"});
    // The row now lives in the s3 collection; its bytes are not
    // under "s3-two" (nothing was ever put there) → 422.
    let (s, v) = crate::test_build::post_json_value(
        fx.app.clone(),
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        &body,
    )
    .await;
    assert_eq!(
        s,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unverifiable transfer: {v}"
    );
}

#[tokio::test]
async fn transfer_s3_to_local_verifies_local_bytes() {
    let fx = write_fixture().await;
    // The row lives in s3; the local destination root already
    // holds the bytes at the same relative path (overlap).
    put_object(
        &fx.fake,
        "my-bucket",
        "books/main/sub/book.epub",
        &fx.book_bytes,
    )
    .await;
    let book_id = fx.db.get_book_by_uuid(&fx.book_uuid).await.unwrap().id;
    fx.db
        .insert_file(
            book_id,
            fx.s3_coll_id,
            "sub/book.epub",
            "sub/book.epub",
            "epub",
            fx.book_bytes.len() as i64,
            1,
            "fp-mover",
            Some(&fx.book_hash),
        )
        .await
        .unwrap();
    sqlx::query("DELETE FROM book_files WHERE collection_id = ?")
        .bind(fx.local_coll_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    std::fs::create_dir_all(fx._dir.path().join("local-dst/sub")).unwrap();
    std::fs::write(
        fx._dir.path().join("local-dst/sub/book.epub"),
        &fx.book_bytes,
    )
    .unwrap();
    let v = move_202(
        &fx,
        "transfer",
        "local-dst",
        std::slice::from_ref(&fx.book_uuid),
    )
    .await;
    let job_id = v["job_id"].as_i64().unwrap();
    run_move_job(&fx.db, fx._dir.path(), job_store(&fx)).await;
    let job = fx.db.get_job(job_id).await.unwrap();
    assert_eq!(job.state, "done", "transfer: {job:?}");
    let row_coll: i64 =
        sqlx::query_scalar("SELECT collection_id FROM book_files WHERE book_id = ?")
            .bind(book_id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    assert_eq!(row_coll, fx.local_dst_id);
    // Transfer never copies and never deletes: the s3 object
    // stays exactly where it was.
    let stored = fetch_object(&fx.fake, "my-bucket", "books/main/sub/book.epub").await;
    assert_eq!(stored, fx.book_bytes, "transfer never deletes objects");
}
