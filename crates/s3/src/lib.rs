//! S3 object-store client + in-memory fake (ADR-0004).
//!
//! The [`ObjectStore`] trait is the async backend seam (D2-A)::
//! download/content, the scanner, uploads, and physical move/copy all
//! `await` these five operations. `SecureCollectionFs` stays
//! local-only; this crate is its S3 counterpart, never a replacement.
//!
//! Two implementations:
//! - [`S3ObjectStore`]: `aws-sdk-s3` over a client built by
//!   [`S3ObjectStore::from_config`] (per-collection region/endpoint
//!   overrides win over `[s3]`; credentials are env-only via the
//!   standard AWS chain, D4).
//! - [`FakeObjectStore`]: in-memory, with version-id simulation and
//!   fault injection, so Slices 3–5 tests are hermetic.
//!
//! The crate is only linked with the `s3` cargo feature on
//! `lgl-server` / `lgl-cli` (D6): default builds never contain the
//! aws/smithy tree, and `cargo test --offline` keeps working.
//!
//! Shipped targets (config only, no code fork): AWS S3 (virtual-hosted
//! default) and Cloudflare R2 (`endpoint_url` + `region = "auto"`).
//! Capability probes (conditional write, versioning) are NEVER
//! assumed: Slices 3/5 probe at runtime (ADR-0004 Consequences).
//! The conditional-write probe lives in [`probe_conditional_write`]
//! (one double-put against a random probe key, then deleted); the
//! write path falls back to stat + hash compare when it reports
//! false.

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

/// Response-override headers baked into one presigned GET (Slice 7,
/// ADR-0004 D1-B): the store signs the response `Content-Type` and
/// `Content-Disposition` at issue time, so S3 serves exactly what the
/// proxied path serves (server-derived, never client-supplied).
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

/// Chunk stream returned by [`ObjectStore::get_range`]: yields the
/// object's bytes in order, ends with `None`, and fails mid-stream
/// with a [`ObjectStoreError`] when the connection dies.
pub type ObjectStream = Pin<Box<dyn Stream<Item = Result<Bytes, ObjectStoreError>> + Send + Sync>>;

/// Chunk stream consumed by [`ObjectStore::put`]: yields the bytes to
/// upload in order. One-shot by definition: a failed `put` consumes
/// the stream and the caller must retry with a fresh one (the SDK
/// cannot replay a streaming request body).
pub type InputStream = Pin<Box<dyn Stream<Item = Result<Bytes, ObjectStoreError>> + Send + Sync>>;

/// One stored object: the metadata half of `list` / `stat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectMeta {
    /// Full object key (bucket + key are the request addressing).
    pub key: String,
    /// Object size in bytes.
    pub size: u64,
    /// Server-side last-modified, second precision on S3 (ADR-0004:
    /// never rely on sub-second differences; the content fingerprint
    /// is the change-detection authority, not this timestamp).
    pub last_modified: Option<OffsetDateTime>,
    /// Entity tag exactly as returned by the store, usually quoted.
    ///
    /// ETag is never treated as a content hash: single-part PUTs
    /// happen to be MD5s, but multipart ETags are `"<hash>-<count>"`
    /// and encode no content-hash meaning (ADR-0004).
    pub etag: Option<String>,
    /// Version id when the bucket has versioning enabled (`None` on
    /// unversioned buckets; `list` entries never carry one — only
    /// `stat` does, see `client` module docs).
    pub version_id: Option<String>,
}

/// A byte range for [`ObjectStore::get_range`], in S3 `Range` syntax:
///
/// - [`ByteRange::Whole`]: the whole object (no `Range` header);
///   the empty object reads as an empty stream.
/// - [`ByteRange::Inclusive`]: `bytes=start-end`; `end` is CLAMPED
///   to the last byte (S3 semantics); `start >= size` fails with
///   [`ObjectStoreError::Permanent`].
/// - [`ByteRange::From`]: `bytes=start-`; `start >= size` fails
///   with `Permanent` (use [`ByteRange::Whole`] for empty objects —
///   `From { start: 0 }` on one is unsatisfiable, exactly like S3).
/// - [`ByteRange::Last`]: `bytes=-suffix`; `suffix` past the start
///   returns the whole object; `suffix == 0` or an empty object
///   fails with `Permanent`.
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
    /// Used by the client (`client` feature); in default builds the
    /// `range_header_strings` test is the consumer.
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
    /// Entity tag of the stored object.
    ///
    /// ETag is never treated as a content hash (single-part PUTs are
    /// MD5-shaped, multipart ETags are `"<hash>-<count>"`).
    pub etag: Option<String>,
    /// Version id assigned when bucket versioning is enabled.
    pub version_id: Option<String>,
}

/// The async S3 object-store seam (ADR-0004 D2-A).
///
/// All methods are direct `.await` calls (never `block_in_place`,
/// `Handle::block_on`, or inline blocking — ADR's async spike
/// measured the panics). `spawn_blocking` is the only sanctioned
/// bridge if a legacy sync caller ever needs one.
#[async_trait::async_trait]
pub trait ObjectStore: Send + Sync {
    /// Every object under `prefix` in `bucket`, walking all pages.
    /// Keys come back in S3 order (lexicographic). Any enumeration
    /// failure fails the whole call — there is no partial listing
    /// (Slice 4 relies on this: an enumeration error blocks
    /// missing-marking, exactly like the local walk rule).
    async fn list(&self, bucket: &str, prefix: &str) -> Result<Vec<ObjectMeta>, ObjectStoreError>;

    /// Metadata for one object. Missing bucket or key is
    /// [`ObjectStoreError::NotFound`].
    async fn stat(&self, bucket: &str, key: &str) -> Result<ObjectMeta, ObjectStoreError>;

    /// A byte stream of `range` over one object. Missing object is
    /// `NotFound`; an unsatisfiable range is `Permanent`. The stream
    /// itself yields `Transient` when a connection dies mid-read.
    ///
    /// `version_id = Some(v)` pins the read to that version (the
    /// snapshot rule for Slice 3: pin the `version_id` reported by
    /// [`stat`](Self::stat) at open, so bytes served are the
    /// point-in-time bytes even if the object is overwritten between
    /// `stat` and this call). `None` reads the current version — on
    /// an unversioned bucket that is the only read there is (a single
    /// GET is the point-in-time read; there is no fd snapshot to
    /// approximate). A pinned read of an unknown version is
    /// `NotFound` (S3's `NoSuchVersion` is a 404-class answer).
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
    /// (`If-None-Match: *`) — the no-clobber fast path (ADR-0004).
    /// A key that already exists fails with
    /// [`ObjectStoreError::PreconditionFailed`]; the caller
    /// re-stats + hash-compares (same hash = idempotent keep,
    /// different hash = refuse). The stream is consumed exactly
    /// like [`put`](Self::put).
    ///
    /// The default implementation reports the backend as not
    /// supporting conditional writes. Backends that only accept the
    /// header without honoring it must NOT override this: a backend
    /// that silently overwrites would fake no-clobber. Only
    /// override when the header is honored (`S3ObjectStore`
    /// verified against SeaweedFS in ADR-0004 — but that verdict is
    /// measured, not assumed: use
    /// [`probe_conditional_write`] to find out about the backend
    /// actually configured).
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

    /// Sign one short-lived GET URL for `bucket`/`key` (Slice 7,
    /// ADR-0004 D1-B): S3 serves the bytes, the caller 302s to the
    /// URL. The returned URL is credential-derived (SigV4 signature)
    /// — it must NEVER be logged (tracing, access logs, error
    /// strings); error tokens carry only `<op>: <code>` and never
    /// the URL or its signature.
    ///
    /// - `version_id = Some(v)` pins the URL to the `stat`-time
    ///   version (same snapshot rule as
    ///   [`get_range`](Self::get_range)); `None` reads current.
    /// - `headers` bakes the response overrides (content type /
    ///   disposition) into the signature; a client `Range` header
    ///   is NOT signed, so it rides onto the redirected S3 request
    ///   (S3 serves Range on presigned GETs).
    /// - `ttl` bounds the URL's life (callers use minutes — a
    ///   captured URL replays until expiry even after logout).
    ///   [`PresigningConfig`] rejects TTLs over one week.
    ///
    /// Signing is offline (no network). The default implementation
    /// fails closed: backends/tests that do not sign report
    /// [`ObjectStoreError::Other`]. [`FakeObjectStore`] overrides it
    /// with a deterministic stub (same observable shape — bucket /
    /// key / version / expiry / response headers in the URL —
    /// never a real signature); the real signer is proven offline
    /// + live (Slice 7 report).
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
