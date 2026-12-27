//! S3 object-store wiring for the read path (`s3` feature only); per-collection region/endpoint win over `[s3]`, clients cached.
//! Startup fails closed when s3 collections exist but the AWS chain does not resolve; store errors map to identical 404 / 503 (logs sanitized).
//! One `get_range` serves both sniff head and body via [`HeadPrefixedStream`].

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

/// One cached client + once-per-client conditional-write probe cell.
#[cfg(feature = "s3")]
struct CachedClient {
    store: Arc<lgl_s3::S3ObjectStore>,
    conditional: Arc<tokio::sync::OnceCell<bool>>,
}

/// Factory resolving one [`lgl_s3::ObjectStore`] per collection location, built once from `[s3]`.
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

    /// Store for one row (`s3_region`/`s3_endpoint` win over `[s3]`).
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

    /// Write store for one row (resolved client + probe cell).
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

/// One write-side store + conditional-write probe cell (probed once per client; never a constant).
pub(crate) struct WriteStore {
    pub store: Arc<dyn lgl_s3::ObjectStore>,
    conditional: Arc<tokio::sync::OnceCell<bool>>,
}

#[cfg(feature = "s3")]
impl WriteStore {
    /// Whether backend honors `If-None-Match: *` (probed once per client, then cached).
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

/// Startup check: s3 collections present → AWS chain must resolve or refuse to start (no credential/bucket in text).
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

/// Map one store failure to uniform responses; only `book_id` logged (never bucket/key).
pub(crate) fn map_store_error(
    err: lgl_s3::ObjectStoreError,
    book_id: i64,
    log: &'static str,
) -> Response {
    use lgl_s3::ObjectStoreError as E;
    match err {
        E::NotFound => not_found_response(),
        // Identical-failure rule: forbidden → same 404 as invisible/nonexistent.
        E::Forbidden => not_found_response(),
        E::PreconditionFailed => {
            tracing::warn!(book_id, "{}", log);
            file_unavailable()
        }
        E::Transient(token) | E::Permanent(token) | E::Other(token) => {
            tracing::warn!(error = %token, book_id, "{}", log);
            file_unavailable()
        }
    }
}

/// Object key for one file row: `<s3_prefix>/<rel_path_norm>` (shared join with scanner).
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

/// Buffer first `want` bytes for sniffing; returned stream replays them then continues.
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
