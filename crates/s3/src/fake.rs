//! In-memory [`crate::ObjectStore`] fake for hermetic tests
//! (Slices 3–5: contract tests against the fake, never against a
//! live bucket).
//!
//! Fidelity limits (documented so tests do not over-claim):
//! - ETags and version ids are synthetic (`fake-etag-<id>`,
//!   `v<id>` — monotonic per put) and never content-derived, so a
//!   test cannot accidentally depend on MD5-shaped ETags;
//! - versioned buckets keep every put's bytes under its version id
//!   (pinned reads return old bytes; `delete` removes only the
//!   current version, like a delete marker — history stays
//!   readable); unversioned buckets keep no history, so a pinned
//!   read there is `NotFound`;
//! - `last_modified` is truncated to whole seconds (S3's real
//!   precision, per ADR-0004);
//! - listing is server-side snapshot under the lock, with only the
//!   page-size/continuation mechanics simulated (no concurrent
//!   mutation mid-list, no truncated-without-token oddity);
//! - range semantics follow the trait contract exactly (end
//!   clamping, unsatisfiable => `Permanent`).
//!
//! Fault injection: [`FakeObjectStore::inject_failure`] queues one
//! error per named op (`"list"`, `"stat"`, `"get_range"`, `"put"`,
//! `"delete"`); the next call of that op consumes and returns it,
//! after which calls behave normally. That is enough to drive the
//! error-mapping tests and Slice 3–5 failure paths without network.

use std::collections::{HashMap, HashSet, VecDeque};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_core::Stream;
use time::OffsetDateTime;

use crate::{
    ByteRange, InputStream, ObjectMeta, ObjectStore, ObjectStoreError, ObjectStream,
    PresignHeaders, PutOutcome,
};

/// S3's maximum list page (1000 keys): the fake's default.
const DEFAULT_PAGE_SIZE: usize = 1000;
/// Read chunk size for byte streams.
const CHUNK: usize = 65_536;

#[derive(Debug, Clone)]
struct StoredObject {
    data: Vec<u8>,
    etag: String,
    version_id: Option<String>,
    last_modified: OffsetDateTime,
}

#[derive(Debug, Default)]
struct FakeState {
    buckets: HashSet<String>,
    versioned_buckets: HashSet<String>,
    objects: HashMap<(String, String), StoredObject>,
    /// Version history: `(bucket, key, version_id) -> bytes`, for
    /// pinned reads on versioned buckets only.
    history: HashMap<(String, String, String), Vec<u8>>,
    next_id: u64,
    page_size: usize,
    /// Whether this fake's backend honors `If-None-Match: *`.
    /// Default `false` (the fake steers both ways; tests set it
    /// explicitly for the probe's `true` arm). When false, an
    /// "if absent" put is an ordinary overwrite — exactly what a
    /// header-ignoring backend does, which the probe detects.
    conditional_put_supported: bool,
    failures: HashMap<&'static str, VecDeque<ObjectStoreError>>,
}

impl FakeState {
    fn page_size(&self) -> usize {
        if self.page_size == 0 {
            DEFAULT_PAGE_SIZE
        } else {
            self.page_size
        }
    }

    fn take_failure(&mut self, op: &'static str) -> Option<ObjectStoreError> {
        self.failures.get_mut(op).and_then(VecDeque::pop_front)
    }

    fn bucket_or_err(&self, bucket: &str) -> Result<(), ObjectStoreError> {
        if self.buckets.contains(bucket) {
            Ok(())
        } else {
            Err(ObjectStoreError::NotFound)
        }
    }
}

/// An in-memory object store. Clone shares the same state (cheap
/// handles to one fake, like a client); interior mutability via a
/// plain `Mutex` — locked only for short, non-awaiting sections.
#[derive(Debug, Clone, Default)]
pub struct FakeObjectStore {
    state: Arc<Mutex<FakeState>>,
}

impl FakeObjectStore {
    /// Empty store, no buckets. Create buckets explicitly with
    /// [`create_bucket`](Self::create_bucket) — like S3, operations
    /// on a missing bucket are `NotFound`.
    pub fn new() -> Self {
        Self::default()
    }

    /// List page size for this fake (small values exercise
    /// pagination without inserting thousands of objects).
    pub fn with_page_size(self, page_size: usize) -> Self {
        self.state.lock().expect("fake lock poisoned").page_size = page_size;
        self
    }

    /// Create a (possibly empty) bucket. Idempotent.
    pub fn create_bucket(&self, name: &str) {
        self.state
            .lock()
            .expect("fake lock poisoned")
            .buckets
            .insert(name.to_string());
    }

    /// Enable versioning for a bucket: subsequent puts assign
    /// version ids and stored objects keep the latest one (real S3
    /// keeps history; the fake surfaces only the current version's
    /// id, which is all the trait exposes).
    pub fn enable_versioning(&self, bucket: &str) {
        self.state
            .lock()
            .expect("fake lock poisoned")
            .versioned_buckets
            .insert(bucket.to_string());
    }

    /// Queue `err` for the next call of `op`: one of `"list"`,
    /// `"stat"`, `"get_range"`, `"put"`, `"put_if_absent"`,
    /// `"delete"`.
    pub fn inject_failure(&self, op: &'static str, err: ObjectStoreError) {
        self.state
            .lock()
            .expect("fake lock poisoned")
            .failures
            .entry(op)
            .or_default()
            .push_back(err);
    }

    /// Whether this fake honors `If-None-Match: *` (the
    /// conditional-put capability the probe measures): `true`
    /// rejects an existing key with `PreconditionFailed`, `false`
    /// overwrites like a header-ignoring backend (the probe then
    /// reports `false` and the write path falls back). Default:
    /// `false` — tests steer both ways explicitly.
    pub fn set_conditional_put_supported(&self, supported: bool) {
        self.state
            .lock()
            .expect("fake lock poisoned")
            .conditional_put_supported = supported;
    }

    /// Current conditional-put flag (probe curling in tests).
    pub fn conditional_put_supported(&self) -> bool {
        self.state
            .lock()
            .expect("fake lock poisoned")
            .conditional_put_supported
    }
}

fn meta_of(key: &str, obj: &StoredObject) -> ObjectMeta {
    ObjectMeta {
        key: key.to_string(),
        size: obj.data.len() as u64,
        last_modified: Some(obj.last_modified),
        etag: Some(obj.etag.clone()),
        version_id: obj.version_id.clone(),
    }
}

/// Resolve a [`ByteRange`] to a half-open byte slice of `data`,
/// following the trait contract: end clamped, unsatisfiable range
/// (start at/past EOF, `Last { suffix: 0 }`, empty object on a
/// non-`Whole` range) => `Permanent`.
fn slice_for_range(data: &[u8], range: ByteRange) -> Result<(usize, usize), ObjectStoreError> {
    let len = data.len() as u64;
    let permanent = || ObjectStoreError::Permanent("invalid range".to_string());
    match range {
        ByteRange::Whole => Ok((0, data.len())),
        ByteRange::Inclusive { start, end } => {
            if len == 0 || start >= len {
                return Err(permanent());
            }
            Ok((start as usize, (end.min(len - 1) + 1) as usize))
        }
        ByteRange::From { start } => {
            if len == 0 || start >= len {
                return Err(permanent());
            }
            Ok((start as usize, data.len()))
        }
        ByteRange::Last { suffix } => {
            if suffix == 0 || len == 0 {
                return Err(permanent());
            }
            let n = suffix.min(len);
            Ok(((len - n) as usize, data.len()))
        }
    }
}

/// In-order byte stream over a snapshot (collected / sliced data).
struct SliceStream {
    chunks: std::vec::IntoIter<Result<Bytes, ObjectStoreError>>,
}

impl Stream for SliceStream {
    type Item = Result<Bytes, ObjectStoreError>;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Ready(self.chunks.next())
    }
}

fn stream_of(data: Vec<u8>) -> ObjectStream {
    let chunks = data
        .chunks(CHUNK)
        .map(|c| Ok(Bytes::copy_from_slice(c)))
        .collect::<Vec<_>>()
        .into_iter();
    Box::pin(SliceStream { chunks })
}

#[async_trait::async_trait]
impl ObjectStore for FakeObjectStore {
    async fn list(&self, bucket: &str, prefix: &str) -> Result<Vec<ObjectMeta>, ObjectStoreError> {
        let mut state = self.state.lock().expect("fake lock poisoned");
        if let Some(err) = state.take_failure("list") {
            return Err(err);
        }
        state.bucket_or_err(bucket)?;
        // Every key in this bucket with the raw string prefix,
        // S3 order (lexicographic), then all pages.
        let mut keys: Vec<&String> = state
            .objects
            .keys()
            .filter(|(b, k)| b == bucket && k.starts_with(prefix))
            .map(|(_, k)| k)
            .collect();
        keys.sort();
        let page_size = state.page_size();
        let mut out = Vec::new();
        // Walk pages by last-seen key (robust to inserts between
        // pages, unlike an index token).
        let mut after: Option<&String> = None;
        loop {
            let page: Vec<&String> = keys
                .iter()
                .copied()
                .filter(|k| after.is_none_or(|a| *k > a))
                .take(page_size)
                .collect();
            if page.is_empty() {
                break;
            }
            let last = page.last().copied();
            for k in page {
                let obj = &state.objects[&(bucket.to_string(), k.clone())];
                out.push(meta_of(k, obj));
            }
            after = last;
            if out.len() >= keys.len() {
                break;
            }
        }
        Ok(out)
    }

    async fn stat(&self, bucket: &str, key: &str) -> Result<ObjectMeta, ObjectStoreError> {
        let mut state = self.state.lock().expect("fake lock poisoned");
        if let Some(err) = state.take_failure("stat") {
            return Err(err);
        }
        state.bucket_or_err(bucket)?;
        state
            .objects
            .get(&(bucket.to_string(), key.to_string()))
            .map(|obj| meta_of(key, obj))
            .ok_or(ObjectStoreError::NotFound)
    }

    async fn get_range(
        &self,
        bucket: &str,
        key: &str,
        range: ByteRange,
        version_id: Option<&str>,
    ) -> Result<ObjectStream, ObjectStoreError> {
        let mut state = self.state.lock().expect("fake lock poisoned");
        if let Some(err) = state.take_failure("get_range") {
            return Err(err);
        }
        state.bucket_or_err(bucket)?;
        // Pinned read: serve the bytes recorded under that version id.
        // An unknown version (or any pin on an unversioned bucket,
        // which keeps no history) is NotFound.
        let data: Vec<u8> = match version_id {
            Some(v) => state
                .history
                .get(&(bucket.to_string(), key.to_string(), v.to_string()))
                .cloned()
                .ok_or(ObjectStoreError::NotFound)?,
            None => state
                .objects
                .get(&(bucket.to_string(), key.to_string()))
                .map(|obj| obj.data.clone())
                .ok_or(ObjectStoreError::NotFound)?,
        };
        let (start, end) = slice_for_range(&data, range)?;
        Ok(stream_of(data[start..end].to_vec()))
    }

    async fn put(
        &self,
        bucket: &str,
        key: &str,
        body: InputStream,
        content_length: u64,
    ) -> Result<PutOutcome, ObjectStoreError> {
        self.put_impl(bucket, key, body, content_length, false)
            .await
    }

    async fn put_if_absent(
        &self,
        bucket: &str,
        key: &str,
        body: InputStream,
        content_length: u64,
    ) -> Result<PutOutcome, ObjectStoreError> {
        self.put_impl(bucket, key, body, content_length, true).await
    }

    async fn delete(&self, bucket: &str, key: &str) -> Result<(), ObjectStoreError> {
        let mut state = self.state.lock().expect("fake lock poisoned");
        if let Some(err) = state.take_failure("delete") {
            return Err(err);
        }
        state.bucket_or_err(bucket)?;
        state.objects.remove(&(bucket.to_string(), key.to_string()));
        Ok(())
    }

    async fn presign_get(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<&str>,
        headers: &PresignHeaders,
        ttl: std::time::Duration,
    ) -> Result<String, ObjectStoreError> {
        let mut state = self.state.lock().expect("fake lock poisoned");
        if let Some(err) = state.take_failure("presign_get") {
            return Err(err);
        }
        drop(state);
        // Deterministic STUB, never a real signature: the same
        // observable shape the SDK signer produces (endpoint /
        // bucket / key / expiry / version / response headers in
        // the URL), so contract tests assert the 302 branch
        // without credentials or network. Signing — real or fake —
        // never checks existence, so this signs any bucket/key.
        let mut url = format!(
            "https://fake-s3.test/{bucket}/{key}?X-Amz-Expires={}&X-Amz-Signature=fake-signature",
            ttl.as_secs()
        );
        if let Some(v) = version_id {
            url.push_str(&format!("&versionId={v}"));
        }
        if let Some(content_type) = headers.content_type.as_deref() {
            url.push_str(&format!(
                "&response-content-type={}",
                percent_encode(content_type)
            ));
        }
        if let Some(content_disposition) = headers.content_disposition.as_deref() {
            url.push_str(&format!(
                "&response-content-disposition={}",
                percent_encode(content_disposition)
            ));
        }
        Ok(url)
    }
}

/// Percent-encode one query value: alphanumerics and `-_.` pass
/// through, everything else becomes `%XX` uppercase hex (same
/// conservative set the SigV4 signer uses for query values).
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl FakeObjectStore {
    /// Shared `put` / `put_if_absent` body: collect the stream,
    /// then (under one lock) check the bucket, the conditional
    /// gate, and store — so a `put_if_absent` check-and-store is
    /// atomic, like S3's.
    async fn put_impl(
        &self,
        bucket: &str,
        key: &str,
        mut body: InputStream,
        content_length: u64,
        if_absent: bool,
    ) -> Result<PutOutcome, ObjectStoreError> {
        {
            let mut state = self.state.lock().expect("fake lock poisoned");
            let op = if if_absent { "put_if_absent" } else { "put" };
            if let Some(err) = state.take_failure(op) {
                return Err(err);
            }
            state.bucket_or_err(bucket)?;
        }
        let mut data = Vec::with_capacity(content_length.min(1 << 20) as usize);
        loop {
            let item = std::future::poll_fn(|cx| body.as_mut().poll_next(cx)).await;
            match item {
                Some(Ok(chunk)) => data.extend_from_slice(&chunk),
                Some(Err(e)) => return Err(e),
                None => break,
            }
        }
        if data.len() as u64 != content_length {
            return Err(ObjectStoreError::Permanent(
                "content-length mismatch".to_string(),
            ));
        }
        let mut state = self.state.lock().expect("fake lock poisoned");
        // A header-honoring backend rejects an existing key here;
        // a header-ignoring one falls through and overwrites —
        // exactly the difference the probe measures.
        if if_absent
            && state.conditional_put_supported
            && state
                .objects
                .contains_key(&(bucket.to_string(), key.to_string()))
        {
            return Err(ObjectStoreError::PreconditionFailed);
        }
        state.next_id += 1;
        let id = state.next_id;
        let version_id = state
            .versioned_buckets
            .contains(bucket)
            .then(|| format!("v{id:08x}"));
        let etag = format!("\"fake-etag-{id:08x}\"");
        if let Some(v) = version_id.as_deref() {
            state.history.insert(
                (bucket.to_string(), key.to_string(), v.to_string()),
                data.clone(),
            );
        }
        state.objects.insert(
            (bucket.to_string(), key.to_string()),
            StoredObject {
                data,
                etag: etag.clone(),
                version_id: version_id.clone(),
                last_modified: OffsetDateTime::from_unix_timestamp(
                    OffsetDateTime::now_utc().unix_timestamp(),
                )
                .expect("now is in range"),
            },
        );
        Ok(PutOutcome {
            etag: Some(etag),
            version_id,
        })
    }
}
