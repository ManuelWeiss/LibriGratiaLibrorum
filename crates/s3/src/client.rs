//! `aws-sdk-s3` implementation of [`crate::ObjectStore`].
//!
//! Construction (`from_config`): [`crate::StoreConfig`] is the
//! `[s3]`/env defaults; [`crate::CollectionOverrides`] carries the
//! per-collection `s3_region`/`s3_endpoint` from the collection row
//! (Slice 3 maps `server`'s `S3Config` → `StoreConfig` and the row
//! fields → overrides — this crate deliberately does not depend on
//! the server/storage crates). Per-collection values WIN; fields left
//! `None` inherit. Credentials come from the standard AWS chain via
//! `aws-config` (D4, env-only): `aws_config::load_defaults` is lazy,
//! so "no credentials" surfaces at the first operation, not here.
//!
//! Addressing: the SDK default is AWS virtual-hosted style. A
//! configured `endpoint_url` switches to that endpoint (Cloudflare
//! R2 = its endpoint URL + `region = "auto"`, both config only);
//! `force_path_style` is for dev/test backends (SeaweedFS), never
//! the shipped default.
//!
//! Timeouts/retries (SDK defaults are NOT acceptable for a bulk
//! scanner — these are explicit, bounded, and documented here):
//! - `connect_timeout = 5s`: a dead endpoint fails fast instead of
//!   stalling every scan op for minutes;
//! - `read_timeout = 30s`: time to the first response byte —
//!   generous for slow-start proxies, tight for dead connections;
//! - `operation_timeout = operation_attempt_timeout = 900s`: the
//!   TOTAL budget per op including retries (15 min). 900s covers
//!   the repo's 500 MiB upload cap at ~4.6 Mbps — the slowest
//!   plausible WAN for a hosted install — while guaranteeing a
//!   scanner op can never exceed 15 minutes no matter the retry
//!   count. Attempt == total because a retry after a long-hung
//!   streaming attempt is pointless; fast-failing attempts (5xx /
//!   throttling) still retry well inside the budget;
//! - `RetryConfig::standard().with_max_attempts(3)`: smithy
//!   classification retries 5xx/429/timeouts with jittered backoff
//!   and never retries 4xx; the 900s total caps everything.
//!
//! Stalled-stream protection stays at the SDK default (throughput
//! floor for mid-stream stalls); the four bounds above still cap
//! the worst case. Per-call `tokio::time::timeout` wrappers are NOT
//! added on top: the SDK's `operation_timeout` is the single budget
//! source.
//!
//! Streaming put bodies are one-shot (the SDK cannot replay a
//! consumed stream): a failed `put` must be retried by the caller
//! with a fresh stream. The exact `content_length` is passed as the
//! size hint, so a short/long body fails the operation instead of
//! silently truncating.

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use aws_config::Region;
use aws_sdk_s3::config::retry::RetryConfig;
use aws_sdk_s3::config::timeout::TimeoutConfig;
use aws_sdk_s3::error::{ProvideErrorMetadata, SdkError};
use aws_sdk_s3::primitives::ByteStream;
use bytes::Bytes;
use futures_core::Stream;
use time::OffsetDateTime;

use crate::{
    ByteRange, InputStream, ObjectMeta, ObjectStore, ObjectStoreError, ObjectStream,
    PresignHeaders, PutOutcome,
};

/// `[s3]`/env defaults for a client: region / endpoint / addressing.
/// No credentials by design (env-only chain, D4).
#[derive(Debug, Clone, Default)]
pub struct StoreConfig {
    /// Region override (`None` = AWS chain default; R2 = `auto`).
    pub region: Option<String>,
    /// Endpoint override (`None` = AWS; R2 / SeaweedFS = the URL).
    pub endpoint_url: Option<String>,
    /// Path-style addressing (dev/test backends). AWS default off.
    pub force_path_style: bool,
}

impl StoreConfig {
    /// Build the defaults from the `LGL_S3_*` environment (Slice 4:
    /// the CLI scan path has no config file, so it shares exactly the
    /// env names the server's `AppConfig` parses — one definition,
    /// no drift). Empty/whitespace values mean unset; the boolean
    /// accepts `1`/`true`/`yes`/`on` case-insensitively, matching
    /// the server config parser.
    pub fn from_env() -> Self {
        let region = std::env::var("LGL_S3_REGION").ok().and_then(|v| {
            let t = v.trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        });
        let endpoint_url = std::env::var("LGL_S3_ENDPOINT_URL").ok().and_then(|v| {
            let t = v.trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        });
        let force_path_style = std::env::var("LGL_S3_FORCE_PATH_STYLE")
            .map(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
            .unwrap_or(false);
        Self {
            region,
            endpoint_url,
            force_path_style,
        }
    }
}

/// The object key for one collection file: `<prefix>/<rel>`.
/// `rel` is the collection-relative `norm` path (the same value the
/// local descriptor-relative open uses); `prefix` carries no
/// trailing slash (validated at creation), so this join is exact.
/// Shared by the server read path and the scanner so the two
/// cannot drift.
pub fn object_key(prefix: &str, rel: &str) -> String {
    format!("{prefix}/{rel}")
}

/// Per-collection location overrides from the collection row
/// (`CollectionRow.s3_region` / `s3_endpoint`). Any `Some` value
/// wins over [`StoreConfig`]; `None` inherits.
#[derive(Debug, Clone, Default)]
pub struct CollectionOverrides {
    pub region: Option<String>,
    pub endpoint_url: Option<String>,
}

/// The `aws-sdk-s3` store. `aws_sdk_s3::Client` is cheap and
/// `Send + Sync`, so one store per (config, overrides) pair is
/// build-once/reuse (Slice 3 builds it in `AppState`).
#[derive(Debug)]
pub struct S3ObjectStore {
    client: aws_sdk_s3::Client,
}

impl S3ObjectStore {
    /// Build a client from `[s3]`/env defaults + optional
    /// per-collection overrides. Never returns an error today
    /// (construction cannot fail; credential resolution is lazy and
    /// surfaces at the first op), but the `Result` keeps the
    /// constructor's fallibility for Slice 3 startup handling.
    pub async fn from_config(
        config: &StoreConfig,
        overrides: Option<&CollectionOverrides>,
    ) -> Result<Self, ObjectStoreError> {
        let region = overrides
            .and_then(|o| o.region.clone())
            .or_else(|| config.region.clone());
        let endpoint = overrides
            .and_then(|o| o.endpoint_url.clone())
            .or_else(|| config.endpoint_url.clone());
        let sdk_config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
        let mut builder = aws_sdk_s3::config::Builder::from(&sdk_config)
            .behavior_version_latest()
            .force_path_style(config.force_path_style)
            .timeout_config(
                TimeoutConfig::builder()
                    .connect_timeout(Duration::from_secs(5))
                    .read_timeout(Duration::from_secs(30))
                    .operation_attempt_timeout(Duration::from_secs(900))
                    .operation_timeout(Duration::from_secs(900))
                    .build(),
            )
            .retry_config(RetryConfig::standard().with_max_attempts(3));
        if let Some(region) = region {
            builder = builder.region(Region::new(region));
        }
        if let Some(endpoint) = endpoint {
            builder = builder.endpoint_url(endpoint);
        }
        Ok(Self {
            client: aws_sdk_s3::Client::from_conf(builder.build()),
        })
    }
}

/// Resolve the standard AWS credential chain exactly as
/// [`S3ObjectStore::from_config`] loads it (`aws_config::load_defaults`,
/// behavior-version-latest), and verify it yields credentials.
///
/// This is the Slice 3 D4 startup check: storage is not optional, so
/// when an s3 collection exists the server must refuse to start if no
/// chain (env / shared files / IMDS / ECS / ...) resolves. Checking
/// env vars alone would false-positive on file/IMDS credentials, so
/// the check goes through the chain provider itself — which means it
/// may reach IMDS and is deliberately NOT called from `--check-config`
/// (which stays I/O-free, shape only).
///
/// The error carries no credential material and no provider detail:
/// only the sanitized `Other` token. Never log a returned credential.
pub async fn resolve_credentials() -> Result<(), ObjectStoreError> {
    use aws_credential_types::provider::ProvideCredentials as _;
    let sdk_config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
    let Some(provider) = sdk_config.credentials_provider() else {
        return Err(ObjectStoreError::Other(
            "credentials: no credentials in chain".to_string(),
        ));
    };
    match provider.provide_credentials().await {
        Ok(_) => Ok(()),
        Err(_) => Err(ObjectStoreError::Other(
            "credentials: chain did not resolve".to_string(),
        )),
    }
}

#[async_trait::async_trait]
impl ObjectStore for S3ObjectStore {
    async fn list(&self, bucket: &str, prefix: &str) -> Result<Vec<ObjectMeta>, ObjectStoreError> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut req = self.client.list_objects_v2().bucket(bucket).prefix(prefix);
            if let Some(t) = token.as_deref() {
                req = req.continuation_token(t);
            }
            let output = req.send().await.map_err(|e| map_error("list", &e))?;
            for obj in output.contents.as_deref().unwrap_or(&[]) {
                let Some(key) = obj.key.as_deref() else {
                    continue;
                };
                out.push(ObjectMeta {
                    key: key.to_string(),
                    size: u64::try_from(obj.size.unwrap_or(0)).unwrap_or(0),
                    last_modified: obj
                        .last_modified
                        .as_ref()
                        .map(|d| unix_seconds(d.secs(), d.subsec_nanos())),
                    etag: obj.e_tag.clone(),
                    // ListObjectsV2 entries never carry version ids
                    // (that needs ListObjectVersions); stat does.
                    version_id: None,
                });
            }
            if !output.is_truncated.unwrap_or(false) {
                return Ok(out);
            }
            match output.next_continuation_token.clone() {
                Some(t) => token = Some(t),
                // Truncated without a token cannot be resumed: fail
                // the whole enumeration rather than returning a
                // partial listing as if it were complete (Slice 4
                // blocks missing-marking on any enumeration error).
                None => {
                    return Err(ObjectStoreError::Other(
                        "list: truncated without continuation token".to_string(),
                    ));
                }
            }
        }
    }

    async fn stat(&self, bucket: &str, key: &str) -> Result<ObjectMeta, ObjectStoreError> {
        let output = self
            .client
            .head_object()
            .bucket(bucket)
            .key(key)
            .send()
            .await
            .map_err(|e| map_error("stat", &e))?;
        Ok(ObjectMeta {
            key: key.to_string(),
            size: u64::try_from(output.content_length.unwrap_or(0)).unwrap_or(0),
            last_modified: output
                .last_modified
                .as_ref()
                .map(|d| unix_seconds(d.secs(), d.subsec_nanos())),
            etag: output.e_tag.clone(),
            version_id: output.version_id.clone(),
        })
    }

    async fn get_range(
        &self,
        bucket: &str,
        key: &str,
        range: ByteRange,
        version_id: Option<&str>,
    ) -> Result<ObjectStream, ObjectStoreError> {
        let mut req = self.client.get_object().bucket(bucket).key(key);
        if let Some(v) = version_id {
            req = req.version_id(v);
        }
        if let Some(header) = range.range_header() {
            req = req.range(header);
        }
        let output = req.send().await.map_err(|e| map_error("get_range", &e))?;
        let reader: Pin<Box<dyn tokio::io::AsyncBufRead + Send + Sync>> =
            Box::pin(output.body.into_async_read());
        Ok(Box::pin(ReadStream { reader }))
    }

    async fn put(
        &self,
        bucket: &str,
        key: &str,
        body: InputStream,
        content_length: u64,
    ) -> Result<PutOutcome, ObjectStoreError> {
        self.put_common(bucket, key, body, content_length, false)
            .await
    }

    async fn put_if_absent(
        &self,
        bucket: &str,
        key: &str,
        body: InputStream,
        content_length: u64,
    ) -> Result<PutOutcome, ObjectStoreError> {
        self.put_common(bucket, key, body, content_length, true)
            .await
    }

    async fn delete(&self, bucket: &str, key: &str) -> Result<(), ObjectStoreError> {
        self.client
            .delete_object()
            .bucket(bucket)
            .key(key)
            .send()
            .await
            .map_err(|e| map_error("delete", &e))?;
        Ok(())
    }

    async fn presign_get(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<&str>,
        headers: &PresignHeaders,
        ttl: Duration,
    ) -> Result<String, ObjectStoreError> {
        // Offline: the orchestrator stops before transmit, so this
        // never reaches the network. The response overrides become
        // signed `response-content-*` query parameters; a client
        // `Range` header is unsigned and rides to S3 on the
        // redirected request. Never log the returned URI (it carries
        // the signature): callers hold it opaquely.
        let config = aws_sdk_s3::presigning::PresigningConfig::expires_in(ttl)
            .map_err(|_| ObjectStoreError::Other("presign_get: expiry out of range".to_string()))?;
        let mut req = self.client.get_object().bucket(bucket).key(key);
        if let Some(v) = version_id {
            req = req.version_id(v);
        }
        if let Some(content_type) = headers.content_type.as_deref() {
            req = req.response_content_type(content_type);
        }
        if let Some(content_disposition) = headers.content_disposition.as_deref() {
            req = req.response_content_disposition(content_disposition);
        }
        req.presigned(config)
            .await
            .map(|r| r.uri().to_string())
            .map_err(|e| map_error("presign_get", &e))
    }
}

impl S3ObjectStore {
    /// Shared `put` / `put_if_absent` body. `if_absent` sends
    /// `If-None-Match: *`; the 412 it elicits is mapped to
    /// [`ObjectStoreError::PreconditionFailed`] by [`map_error`].
    async fn put_common(
        &self,
        bucket: &str,
        key: &str,
        body: InputStream,
        content_length: u64,
        if_absent: bool,
    ) -> Result<PutOutcome, ObjectStoreError> {
        let stream_body = StreamBody {
            inner: body,
            ended: false,
            expected: content_length,
        };
        let mut req = self
            .client
            .put_object()
            .bucket(bucket)
            .key(key)
            .body(ByteStream::from_body_1_x(stream_body))
            .content_length(i64::try_from(content_length).unwrap_or(i64::MAX));
        if if_absent {
            req = req.if_none_match("*");
        }
        let output = req.send().await.map_err(|e| map_error("put", &e))?;
        Ok(PutOutcome {
            etag: output.e_tag.clone(),
            version_id: output.version_id.clone(),
        })
    }
}

/// Map an SDK failure onto [`ObjectStoreError`]. Service errors are
/// classified by S3 error code first, HTTP status second; messages
/// hold only the operation + code/status token — never SDK Display
/// text (a compromised endpoint could echo request data back, and
/// credential-adjacent strings must not reach logs).
fn map_error<E>(op: &str, err: &SdkError<E>) -> ObjectStoreError
where
    E: aws_sdk_s3::error::ProvideErrorMetadata,
{
    match err {
        SdkError::TimeoutError(_) | SdkError::DispatchFailure(_) | SdkError::ResponseError(_) => {
            ObjectStoreError::Transient(format!("{op}: transport failure"))
        }
        SdkError::ServiceError(_) => {
            let code = err.meta().code();
            let status = err.raw_response().map(|r| r.status().as_u16());
            let token = match code {
                Some(c) => c.to_string(),
                None => match status {
                    Some(s) => format!("http {s}"),
                    None => "unknown".to_string(),
                },
            };
            match (code, status) {
                (Some("PreconditionFailed"), _) => ObjectStoreError::PreconditionFailed,
                (Some("NoSuchKey"), _) | (Some("NoSuchBucket"), _) | (Some("NotFound"), _) => {
                    ObjectStoreError::NotFound
                }
                (None, Some(404)) => ObjectStoreError::NotFound,
                (Some("AccessDenied"), _)
                | (Some("InvalidAccessKeyId"), _)
                | (Some("InvalidClientTokenId"), _)
                | (Some("SignatureDoesNotMatch"), _) => ObjectStoreError::Forbidden,
                (None, Some(401)) | (None, Some(403)) => ObjectStoreError::Forbidden,
                (_, Some(408)) | (_, Some(429)) => {
                    ObjectStoreError::Transient(format!("{op}: {token}"))
                }
                (_, Some(s)) if (500..600).contains(&s) => {
                    ObjectStoreError::Transient(format!("{op}: {token}"))
                }
                (Some("RequestTimeout"), _)
                | (Some("RequestLimitExceeded"), _)
                | (Some("Throttling"), _)
                | (Some("ThrottlingException"), _)
                | (Some("SlowDown"), _)
                | (Some("InternalError"), _)
                | (Some("InternalFailure"), _)
                | (Some("ServiceUnavailable"), _) => {
                    ObjectStoreError::Transient(format!("{op}: {token}"))
                }
                (Some(_), Some(s)) if (400..500).contains(&s) => {
                    ObjectStoreError::Permanent(format!("{op}: {token}"))
                }
                (None, Some(s)) if (400..500).contains(&s) => {
                    ObjectStoreError::Permanent(format!("{op}: {token}"))
                }
                (Some(_), _) => ObjectStoreError::Permanent(format!("{op}: {token}")),
                _ => ObjectStoreError::Other(format!("{op}: {token}")),
            }
        }
        SdkError::ConstructionFailure(_) => {
            ObjectStoreError::Other(format!("{op}: construction failure"))
        }
        _ => ObjectStoreError::Other(format!("{op}: sdk failure")),
    }
}

/// Convert a smithy timestamp to [`OffsetDateTime`]: second precision
/// plus sub-second nanos (callers must not depend on sub-second
/// differences — S3's `LastModified` is second-precision).
fn unix_seconds(secs: i64, nanos: u32) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(secs).unwrap_or(OffsetDateTime::UNIX_EPOCH)
        + time::Duration::nanoseconds(i64::from(nanos))
}

/// A readable chunk stream over a `get_object` response body. The
/// SDK `ByteStream` is exposed as `tokio::io::AsyncBufRead`
/// (`into_async_read`, rt-tokio); this adapter yields each buffered
/// chunk as one item and classifies a mid-read failure as
/// `Transient` (the caller may re-GET; a broken connection is
/// neither a missing object nor a bad request).
struct ReadStream {
    reader: Pin<Box<dyn tokio::io::AsyncBufRead + Send + Sync>>,
}

impl Stream for ReadStream {
    type Item = Result<Bytes, ObjectStoreError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        match this.reader.as_mut().poll_fill_buf(cx) {
            Poll::Ready(Ok(buf)) => {
                if buf.is_empty() {
                    Poll::Ready(None)
                } else {
                    let chunk = Bytes::copy_from_slice(buf);
                    let len = chunk.len();
                    this.reader.as_mut().consume(len);
                    Poll::Ready(Some(Ok(chunk)))
                }
            }
            Poll::Ready(Err(_)) => Poll::Ready(Some(Err(ObjectStoreError::Transient(
                "get_range: read failure".to_string(),
            )))),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// An `http_body` request body over the caller's [`InputStream`],
/// for feeding `put_object` via `ByteStream::from_body_1_x`. The
/// exact `expected` length is the size hint: a body that yields the
/// wrong byte count fails the operation rather than truncating.
struct StreamBody {
    inner: InputStream,
    ended: bool,
    expected: u64,
}

impl http_body::Body for StreamBody {
    type Data = Bytes;
    type Error = ObjectStoreError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_next(cx) {
            Poll::Ready(Some(Ok(bytes))) => Poll::Ready(Some(Ok(http_body::Frame::data(bytes)))),
            Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(e))),
            Poll::Ready(None) => {
                this.ended = true;
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.ended
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact(self.expected)
    }
}
