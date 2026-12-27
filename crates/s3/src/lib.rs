//! S3 object-store client + in-memory fake.
//!
//! [`ObjectStore`] is the async backend seam; [`S3ObjectStore`] is the
//! real client, [`FakeObjectStore`] the hermetic fake. Default builds
//! never link aws/smithy (feature `client` only). Capability probes
//! (conditional write, versioning) are never assumed — measured at
//! runtime via [`probe_conditional_write`], falling back to stat + hash
//! compare when unsupported.

#[cfg(feature = "client")]
mod client;
mod error;
mod fake;
mod probe;

#[cfg(test)]
mod s3_tests;

#[cfg(feature = "client")]
pub use client::{
    CollectionOverrides, S3ObjectStore, StoreConfig, object_key, resolve_credentials,
};
pub use error::ObjectStoreError;
pub use fake::FakeObjectStore;
pub use probe::probe_conditional_write;

/// Response-override headers baked into one presigned GET. Content-Type
/// and Content-Disposition are server-derived, never client-supplied;
/// `None` leaves the stored object's header untouched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PresignHeaders {
    /// `response-content-type` override (e.g. `application/epub+zip`).
    pub content_type: Option<String>,
    /// `response-content-disposition` override (e.g.
    /// `attachment; filename="book.epub"`).
    pub content_disposition: Option<String>,
}

use bytes::Bytes;
use futures_core::Stream;
use std::pin::Pin;
use time::OffsetDateTime;

/// Chunk stream from [`ObjectStore::get_range`]: yields bytes in order,
/// ends with `None`, fails mid-stream with [`ObjectStoreError`] if the connection dies.
pub type ObjectStream = Pin<Box<dyn Stream<Item = Result<Bytes, ObjectStoreError>> + Send + Sync>>;

/// Chunk stream consumed by [`ObjectStore::put`]: one-shot — a failed
/// `put` consumes it, and the caller must retry with a fresh one.
pub type InputStream = Pin<Box<dyn Stream<Item = Result<Bytes, ObjectStoreError>> + Send + Sync>>;

/// One stored object: the metadata half of `list` / `stat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectMeta {
    /// Full object key (bucket + key are the request addressing).
    pub key: String,
    /// Object size in bytes.
    pub size: u64,
    /// Server-side last-modified, second precision on S3. Never rely on
    /// sub-second differences; the content fingerprint is the authority.
    pub last_modified: Option<OffsetDateTime>,
    /// Entity tag exactly as returned by the store, usually quoted.
    /// Never treated as a content hash — multipart ETags are
    /// `"<hash>-<count>"` and encode no content-hash meaning.
    pub etag: Option<String>,
    /// Version id when the bucket has versioning (`None` on unversioned
    /// buckets; `list` never carries one — only `stat` does).
    pub version_id: Option<String>,
}

/// A byte range for [`ObjectStore::get_range`], in S3 `Range` syntax.
/// `Inclusive` ends are clamped to the last byte; `start >= size`
/// fails with [`ObjectStoreError::Permanent`]; `Last` with
/// `suffix == 0` or on an empty object also fails. Use
/// [`ByteRange::Whole`] for whole-object reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    /// `bytes=start-end` (end inclusive, clamped by the store).
    Inclusive { start: u64, end: u64 },
    /// `bytes=start-` to the end of the object.
    From { start: u64 },
    /// `bytes=-suffix`, the last `suffix` bytes of the object.
    Last { suffix: u64 },
    /// The whole object (no `Range` header sent).
    Whole,
}

impl ByteRange {
    /// The S3 `Range` header value, or `None` for [`ByteRange::Whole`]
    /// (no header is sent — the empty-object-safe whole read).
    #[cfg_attr(not(feature = "client"), allow(dead_code))]
    pub(crate) fn range_header(self) -> Option<String> {
        match self {
            ByteRange::Inclusive { start, end } => Some(format!("bytes={start}-{end}")),
            ByteRange::From { start } => Some(format!("bytes={start}-")),
            ByteRange::Last { suffix } => Some(format!("bytes=-{suffix}")),
            ByteRange::Whole => None,
        }
    }
}

/// Result of a successful [`ObjectStore::put`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutOutcome {
    /// Entity tag of the stored object (never a content hash).
    pub etag: Option<String>,
    /// Version id assigned when bucket versioning is enabled.
    pub version_id: Option<String>,
}

/// The async S3 object-store seam. All methods are direct `.await`
/// calls; `spawn_blocking` is the only sanctioned bridge for legacy
/// sync callers.
#[async_trait::async_trait]
pub trait ObjectStore: Send + Sync {
    /// Every object under `prefix` in `bucket`, walking all pages.
    /// Keys come back in S3 order (lexicographic). Any enumeration
    /// failure fails the whole call — there is no partial listing, so
    /// an enumeration error blocks missing-marking.
    async fn list(&self, bucket: &str, prefix: &str) -> Result<Vec<ObjectMeta>, ObjectStoreError>;

    /// Metadata for one object. Missing bucket or key is
    /// [`ObjectStoreError::NotFound`].
    async fn stat(&self, bucket: &str, key: &str) -> Result<ObjectMeta, ObjectStoreError>;

    /// A byte stream of `range` over one object. Missing object is
    /// `NotFound`; an unsatisfiable range is `Permanent`. The stream
    /// itself yields `Transient` when a connection dies mid-read.
    ///
    /// `version_id = Some(v)` pins the read to the `stat`-time version
    /// (bytes served are the point-in-time bytes even if the object is
    /// overwritten between `stat` and this call); `None` reads the
    /// current version. A pinned read of an unknown version is
    /// `NotFound`.
    async fn get_range(
        &self,
        bucket: &str,
        key: &str,
        range: ByteRange,
        version_id: Option<&str>,
    ) -> Result<ObjectStream, ObjectStoreError>;

    /// Upload `body` as one object, expecting exactly
    /// `content_length` bytes. The stream is consumed (see
    /// [`InputStream`]). Errors: `NotFound` (bucket), `Forbidden`,
    /// `Transient` (retryable), `Permanent` (e.g. length mismatch),
    /// `Other` (unclassified).
    async fn put(
        &self,
        bucket: &str,
        key: &str,
        body: InputStream,
        content_length: u64,
    ) -> Result<PutOutcome, ObjectStoreError>;

    /// Upload `body` as one object ONLY if the key is absent
    /// (`If-None-Match: *`) — the no-clobber fast path. A key that
    /// already exists fails with
    /// [`ObjectStoreError::PreconditionFailed`]; the caller
    /// re-stats + hash-compares. The stream is consumed like
    /// [`put`](Self::put).
    ///
    /// The default implementation reports the backend as not
    /// supporting conditional writes. Only override when the header is
    /// honored — a backend that silently overwrites would fake
    /// no-clobber. Use [`probe_conditional_write`] to find out about
    /// the backend actually configured.
    async fn put_if_absent(
        &self,
        bucket: &str,
        key: &str,
        body: InputStream,
        content_length: u64,
    ) -> Result<PutOutcome, ObjectStoreError> {
        let _ = (bucket, key, body, content_length);
        Err(ObjectStoreError::Other(
            "put_if_absent: unsupported".to_string(),
        ))
    }

    /// Delete an object. Idempotent like S3: deleting a missing key
    /// succeeds (deleting a missing bucket is `NotFound`).
    async fn delete(&self, bucket: &str, key: &str) -> Result<(), ObjectStoreError>;

    /// Sign one short-lived GET URL for `bucket`/`key`. The returned
    /// URL is credential-derived (SigV4 signature) — it must NEVER be
    /// logged (tracing, access logs, error strings); error tokens
    /// carry only `<op>: <code>` and never the URL or signature.
    ///
    /// - `version_id = Some(v)` pins the URL to the `stat`-time
    ///   version (same snapshot rule as
    ///   [`get_range`](Self::get_range)); `None` reads current.
    /// - `headers` bakes the response overrides (content type /
    ///   disposition) into the signature; a client `Range` header
    ///   is NOT signed, so it rides onto the redirected S3 request.
    /// - `ttl` bounds the URL's life; [`PresigningConfig`] rejects
    ///   TTLs over one week.
    ///
    /// Signing is offline (no network). The default fails closed
    /// ([`ObjectStoreError::Other`]); [`FakeObjectStore`] overrides
    /// with a deterministic stub, never a real signature.
    async fn presign_get(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<&str>,
        headers: &PresignHeaders,
        ttl: std::time::Duration,
    ) -> Result<String, ObjectStoreError> {
        let _ = (bucket, key, version_id, headers, ttl);
        Err(ObjectStoreError::Other(
            "presign_get: unsupported".to_string(),
        ))
    }
}
