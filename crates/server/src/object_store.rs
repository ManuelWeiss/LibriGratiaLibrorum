//! S3 object-store wiring for the read path (ADR-0004 D1/D2/D4, Slice 3).
//!
//! Compiled only with the `s3` feature (D6): default builds contain no
//! aws/smithy tree and are byte-identical in behaviour.
//!
//! - [`ObjectStoreFactory`] is built once at startup from
//!   `AppConfig.s3` and lives in [`crate::state::AppState`]. Per
//!   request it resolves the client for the request's collection:
//!   per-collection `s3_region`/`s3_endpoint` from the collection
//!   row win over `[s3]` (see [`lgl_s3::S3ObjectStore::from_config`]).
//!   Clients are cached per `(region, endpoint)` override pair.
//! - `ensure_s3_credentials` is the D4 fail-closed startup check:
//!   when any s3 collection exists in the DB, the standard AWS
//!   credential chain must resolve (same chain the client uses, via
//!   [`lgl_s3::resolve_credentials`]) or the server refuses to start.
//!   `--check-config` never calls it (it returns before `Db::open`
//!   and stays I/O-free, shape only).
//! - [`map_store_error`] maps store errors onto the uniform
//!   `problem+json` responses: `NotFound` → the identical 404,
//!   `Forbidden` → the identical 404 as well (never a distinct
//!   "exists but not allowed" signal — the identical-failure rule),
//!   `Transient`/`Permanent`/`Other` → 503 `file_unavailable`
//!   (the DB says the object is present, so its absence/failure is a
//!   server-side inconsistency, same rule as missing-on-disk).
//!   Logs carry only sanitized error tokens / book ids — never a
//!   bucket, key, or credential.
//! - [`HeadPrefixedStream`] replays the sniff head buffered by
//!   [`peek_stream_head`] ahead of the rest of the store stream, so
//!   one `get_range` stream per body serves both MIME sniffing and
//!   bytes (the head is never a second body fetch).

use std::collections::{HashMap, VecDeque};
use std::future::poll_fn;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::response::Response;
use bytes::Bytes;
use futures_core::Stream;

use crate::errors::{file_unavailable, not_found_response};

/// Cached clients keyed by `(region, endpoint)` overrides.
#[cfg(feature = "s3")]
type ClientCache = HashMap<(Option<String>, Option<String>), CachedClient>;

/// One cached client plus its once-per-client conditional-write
/// probe cell (Slice 5): intended behavior is probed lazily at
/// first write (see [`WriteStore::conditional_write`]).
#[cfg(feature = "s3")]
struct CachedClient {
    store: Arc<lgl_s3::S3ObjectStore>,
    conditional: Arc<tokio::sync::OnceCell<bool>>,
}

/// Factory resolving one [`lgl_s3::ObjectStore`] per collection
/// location, built once from `[s3]` at startup.
#[cfg(feature = "s3")]
pub(crate) struct ObjectStoreFactory {
    config: lgl_s3::StoreConfig,
    cache: Arc<tokio::sync::Mutex<ClientCache>>,
    /// Test-only override (the fake): every lookup returns it.
    #[cfg(test)]
    test_store: Option<Arc<dyn lgl_s3::ObjectStore>>,
    /// Probe cell for the test-override store (one per factory).
    #[cfg(test)]
    test_conditional: Arc<tokio::sync::OnceCell<bool>>,
}

#[cfg(feature = "s3")]
impl std::fmt::Debug for ObjectStoreFactory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObjectStoreFactory")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "s3")]
impl ObjectStoreFactory {
    pub(crate) fn new(config: lgl_s3::StoreConfig) -> Self {
        Self {
            config,
            cache: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            #[cfg(test)]
            test_store: None,
            #[cfg(test)]
            test_conditional: Arc::new(tokio::sync::OnceCell::new()),
        }
    }

    /// The store for one collection row: its `s3_region` /
    /// `s3_endpoint` overrides win over `[s3]`.
    pub(crate) async fn store_for(
        &self,
        region: Option<&str>,
        endpoint: Option<&str>,
    ) -> Result<Arc<dyn lgl_s3::ObjectStore>, lgl_s3::ObjectStoreError> {
        #[cfg(test)]
        if let Some(store) = &self.test_store {
            return Ok(Arc::clone(store));
        }
        let key = (region.map(str::to_string), endpoint.map(str::to_string));
        let mut cache = self.cache.lock().await;
        if let Some(cached) = cache.get(&key) {
            let cloned: Arc<lgl_s3::S3ObjectStore> = Arc::clone(&cached.store);
            let store: Arc<dyn lgl_s3::ObjectStore> = cloned;
            return Ok(store);
        }
        let overrides = lgl_s3::CollectionOverrides {
            region: key.0.clone(),
            endpoint_url: key.1.clone(),
        };
        let store = lgl_s3::S3ObjectStore::from_config(&self.config, Some(&overrides)).await?;
        let store = Arc::new(store);
        let conditional = Arc::new(tokio::sync::OnceCell::new());
        cache.insert(
            key,
            CachedClient {
                store: Arc::clone(&store),
                conditional,
            },
        );
        let store: Arc<dyn lgl_s3::ObjectStore> = store;
        Ok(store)
    }

    /// The write store for one collection row (Slice 5): the
    /// resolved client plus the once-per-client conditional-write
    /// probe cell — see [`WriteStore`].
    pub(crate) async fn store_for_write(
        &self,
        region: Option<&str>,
        endpoint: Option<&str>,
    ) -> Result<WriteStore, lgl_s3::ObjectStoreError> {
        #[cfg(test)]
        if let Some(store) = &self.test_store {
            return Ok(WriteStore {
                store: Arc::clone(store),
                conditional: Arc::clone(&self.test_conditional),
            });
        }
        let key = (region.map(str::to_string), endpoint.map(str::to_string));
        let mut cache = self.cache.lock().await;
        if let Some(cached) = cache.get(&key) {
            let cloned: Arc<lgl_s3::S3ObjectStore> = Arc::clone(&cached.store);
            let store: Arc<dyn lgl_s3::ObjectStore> = cloned;
            return Ok(WriteStore {
                store,
                conditional: Arc::clone(&cached.conditional),
            });
        }
        let overrides = lgl_s3::CollectionOverrides {
            region: key.0.clone(),
            endpoint_url: key.1.clone(),
        };
        let store = lgl_s3::S3ObjectStore::from_config(&self.config, Some(&overrides)).await?;
        let store = Arc::new(store);
        let conditional = Arc::new(tokio::sync::OnceCell::new());
        cache.insert(
            key,
            CachedClient {
                store: Arc::clone(&store),
                conditional: Arc::clone(&conditional),
            },
        );
        let store: Arc<dyn lgl_s3::ObjectStore> = store;
        Ok(WriteStore { store, conditional })
    }

    #[cfg(test)]
    pub(crate) fn with_test_store(mut self, store: Arc<dyn lgl_s3::ObjectStore>) -> Self {
        self.test_store = Some(store);
        self
    }
}

/// One write-side store: the resolved [`lgl_s3::ObjectStore`]
/// plus the conditional-write probe cell for its client.
///
/// The probe (ADR-0004 consequence, Slice 5 decision 1) runs on
/// the FIRST write per client (the `OnceCell`): a one-time
/// double-put probe against the collection's bucket — see
/// [`lgl_s3::probe_conditional_write`]. It is never recorded as a
/// constant: SeaweedFS's measured `true` is data, AWS/R2 `true`
/// must be measured the same way, and every deployment probes its
/// own backend. The outcome is traced once (sanitized: only the
/// decision), never logged with bucket/key/credential data.
pub(crate) struct WriteStore {
    pub store: Arc<dyn lgl_s3::ObjectStore>,
    conditional: Arc<tokio::sync::OnceCell<bool>>,
}

#[cfg(feature = "s3")]
impl WriteStore {
    /// Whether this client's backend honors `If-None-Match: *`.
    /// Probes on first call (one-time, per client pair), then
    /// cached for the process lifetime.
    pub(crate) async fn conditional_write(&self, bucket: &str) -> bool {
        let store = Arc::clone(&self.store);
        let bucket = bucket.to_string();
        *self
            .conditional
            .get_or_init(|| async move {
                let supported = lgl_s3::probe_conditional_write(&*store, &bucket).await;
                tracing::info!(supported, "s3 conditional write probe");
                supported
            })
            .await
    }
}

/// D4 startup check: with any s3 collection present, the AWS
/// credential chain must resolve or the server refuses to start.
/// Logged/returned text names no credential and no bucket.
#[cfg(feature = "s3")]
pub(crate) async fn ensure_s3_credentials(db: &lgl_storage::Db) -> anyhow::Result<()> {
    let collections = db
        .list_collections()
        .await
        .map_err(|e| anyhow::anyhow!("s3 credential check: database unavailable: {e}"))?;
    if !collections.iter().any(|c| c.backend == "s3") {
        return Ok(());
    }
    lgl_s3::resolve_credentials().await.map_err(|_| {
        anyhow::anyhow!(
            "s3 collections exist but the AWS credential chain does not resolve; \
             configure credentials (env / shared files / IMDS) and restart"
        )
    })?;
    Ok(())
}

/// Map one store failure onto the uniform responses (see module
/// docs). `log` names the caller; `book_id` is the only row identity
/// ever logged (never bucket/key).
pub(crate) fn map_store_error(
    err: lgl_s3::ObjectStoreError,
    book_id: i64,
    log: &'static str,
) -> Response {
    use lgl_s3::ObjectStoreError as E;
    match err {
        E::NotFound => not_found_response(),
        // Identical-failure rule: a store-side "forbidden" (bucket
        // credentials may not read) must not become a distinct
        // exists-but-not-allowed signal. Answer the same 404 as
        // invisible/nonexistent.
        E::Forbidden => not_found_response(),
        // Never produced by the read path (only `put_if_absent`
        // yields it): fail closed as a server-side inconsistency,
        // like any other non-404 store failure.
        E::PreconditionFailed => {
            tracing::warn!(book_id, "{}", log);
            file_unavailable()
        }
        E::Transient(token) | E::Permanent(token) | E::Other(token) => {
            // `token` is the sanitized `<op>: <code>` string from
            // `lgl-s3`; it never carries bucket/key/credential data.
            tracing::warn!(error = %token, book_id, "{}", log);
            file_unavailable()
        }
    }
}

/// The object key for one file row: `<s3_prefix>/<rel_path_norm>`.
/// `norm` is the canonical relative path (the same value the local
/// descriptor-relative open uses); `prefix` is validated to have no
/// trailing slash at creation, so this join is exact. Delegates to
/// the shared [`lgl_s3::object_key`] so the server read path and
/// the scanner cannot drift.
pub(crate) fn s3_key(prefix: &str, rel_path_norm: &str) -> String {
    lgl_s3::object_key(prefix, rel_path_norm)
}

/// Bytes buffered from the head of a store stream, replayed first.
pub(crate) struct HeadPrefixedStream {
    head: VecDeque<Bytes>,
    inner: lgl_s3::ObjectStream,
}

impl Stream for HeadPrefixedStream {
    type Item = Result<Bytes, lgl_s3::ObjectStoreError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if let Some(chunk) = self.head.pop_front() {
            return Poll::Ready(Some(Ok(chunk)));
        }
        Pin::new(&mut self.inner).poll_next(cx)
    }
}

/// Poll a fresh store stream until at least `want` bytes (or EOF)
/// are buffered, returning the sniff head (first `want` bytes) plus
/// a stream that replays the buffered chunks then continues the
/// original stream. A mid-read failure while peeking becomes the
/// mapped response (no half-sent headers: the caller has not
/// answered yet).
pub(crate) async fn peek_stream_head(
    mut stream: lgl_s3::ObjectStream,
    want: usize,
    book_id: i64,
    log: &'static str,
) -> Result<(Vec<u8>, HeadPrefixedStream), Response> {
    let mut chunks: VecDeque<Bytes> = VecDeque::new();
    let mut head: Vec<u8> = Vec::new();
    while head.len() < want {
        let item = poll_fn(|cx| stream.as_mut().poll_next(cx)).await;
        match item {
            Some(Ok(chunk)) => {
                head.extend_from_slice(&chunk);
                chunks.push_back(chunk);
            }
            Some(Err(e)) => return Err(map_store_error(e, book_id, log)),
            None => break,
        }
    }
    head.truncate(want);
    Ok((
        head,
        HeadPrefixedStream {
            head: chunks,
            inner: stream,
        },
    ))
}
