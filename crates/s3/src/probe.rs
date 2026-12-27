//! Runtime capability probe: does this store honor conditional
//! PUT (`If-None-Match: *`)? Conditional writes are MEASURED, never
//! assumed — the probe does two `put_if_absent` writes of a small
//! probe object (fresh random key must succeed, second must fail
//! with `PreconditionFailed`), then deletes it. A backend that
//! ignores the header answers the second put with success and the
//! probe reports `false`; the write path then uses head-then-put +
//! hash-compare, correct on every backend including
//! header-ignoring ones.
//!
//! Cost: two puts + one delete, once per client (the server caches
//! the answer). The probe object lives at the bucket root under
//! `.lgl-s3-probe/` with a random suffix (nanoseconds + counter +
//! pid), so a leftover probe from a crashed run would only cost a
//! wrong `false` (the fallback), never a clobber. The probe never
//! logs: the caller records the decision.

use bytes::Bytes;
use std::pin::Pin;
use std::task::{Context, Poll};

use crate::{InputStream, ObjectStore, ObjectStoreError};

/// One-chunk input stream for the probe body.
struct OneChunk {
    chunk: Option<Result<Bytes, ObjectStoreError>>,
}

impl futures_core::Stream for OneChunk {
    type Item = Result<Bytes, ObjectStoreError>;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Ready(self.chunk.take())
    }
}

/// One never-reused probe key (nanosecond clock + atomic counter +
/// process id, hex-rendered).
fn probe_key() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(".lgl-s3-probe/{nanos:x}-{n:x}-{:x}", std::process::id())
}

async fn probe_conditional_write_for_key(store: &dyn ObjectStore, bucket: &str, key: &str) -> bool {
    fn body() -> InputStream {
        Box::pin(OneChunk {
            chunk: Some(Ok(Bytes::copy_from_slice(b"lgl-probe"))),
        })
    }
    if store.put_if_absent(bucket, key, body(), 9).await.is_err() {
        return false;
    }
    let second = store.put_if_absent(bucket, key, body(), 9).await;
    let supported = matches!(second, Err(ObjectStoreError::PreconditionFailed));
    // Best-effort cleanup: the probe object never outlives the probe.
    let _ = store.delete(bucket, key).await;
    supported
}

/// Probe whether `store` honors `If-None-Match: *` on PUT against
/// `bucket` (see module docs). Any error, or a second put that
/// succeeds (the header was ignored), reports `false` — the
/// caller then uses stat + hash compare, correct everywhere.
pub async fn probe_conditional_write(store: &dyn ObjectStore, bucket: &str) -> bool {
    probe_conditional_write_for_key(store, bucket, &probe_key()).await
}
