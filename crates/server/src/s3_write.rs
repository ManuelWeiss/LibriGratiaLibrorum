//! S3 write-path protocol helpers (ADR-0004 Slice 5): the async
//! counterpart of `physical::stage_file` for every staging
//! direction except local→local (which keeps the sync path
//! byte-identical).
//!
//! Compiled only with the `s3` feature (D6); default builds
//! contain none of this code and every local path is untouched.
//!
//! Protocol (mirrors the local hash-verify-then-commit):
//! 1. Source stat + full hash: the stored hash (when the row
//!    carries one) must equal the computed one — a mismatch
//!    fails, never silently re-homes changed bytes.
//! 2. No-clobber copy into the destination:
//!    - s3 destination: `stat` → any existing object is
//!      hash-compared (same hash = idempotent keep, different
//!      bytes = [`StageError::Conflict`]); an absent key is
//!      written (`put_if_absent` when the runtime probe says the
//!      backend honors conditional writes, plain `put`
//!      otherwise); a lost race (`PreconditionFailed`) is judged
//!      by the same re-stat + re-hash rule. Then a destination
//!      re-hash verify: what landed must equal the source hash.
//!      The plain-put fallback guards every pre-existing object
//!      exactly; only a write landing inside the exact stat→put
//!      window can clobber (the reason conditional writes
//!      exist — the fallback documents, not hides, that window).
//!    - local destination: collfs `write_stream` (NOREPLACE +
//!      fsync + atomic rename) fed by a bounded async pump, then
//!      the same local re-hash + fingerprint as `stage_file`.
//! 3. Commit (the caller's single transaction): the source stays
//!    authoritative until then. A failed PUT/verify removes OUR
//!    partial object best-effort (never the race winner's: the
//!    `PreconditionFailed` path deletes nothing) and the caller
//!    fails the job with the pre-existing shapes.
//!
//! Hash and fingerprint values come from the scanner's own
//! constructions (`blake3` streaming over store streams +
//! `lgl_scanner::fingerprint_hash`), so rows written through
//! this path format identically across backends — a later scan
//! converges (the tests assert exactly that).
//!
//! Bridges: sync `Read` ↔ async streams go through bounded
//! channels on `spawn_blocking` threads (the only sanctioned
//! bridge, per ADR-0004's async spike); no whole object is ever
//! buffered in memory. Multipart PUT is NOT built: the 500 MiB
//! upload cap stays far below S3's 5 GiB single-PUT limit, so
//! one streamed PUT serves every legal object (the SDK streams
//! the body; memory stays bounded by the channel window).

use std::future::poll_fn;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures_core::Stream;
use lgl_s3::{ByteRange, InputStream, ObjectStore, ObjectStoreError, ObjectStream};

/// One end of a staged byte transfer: a local collection handle,
/// or one s3 object (bucket + collection prefix; the object key
/// is always `<prefix>/<norm>` — the same join the read path and
/// the scanner use).
pub(crate) enum StageEnd {
    Local(Arc<dyn lgl_collfs::SecureCollectionFs>),
    S3 {
        store: Arc<dyn ObjectStore>,
        bucket: String,
        prefix: String,
    },
}

/// Why a staged write stopped. The job maps every variant onto
/// its existing failure message channel (sanitized strings only —
/// never bucket, key, or credential data); the upload maps
/// `Conflict` onto "take the next name" and the rest onto a
/// generic 500.
#[derive(Debug)]
pub(crate) enum StageError {
    /// The source object/file does not match its row (size or
    /// stored hash differs): it changed since scan.
    SourceChanged,
    /// The source is gone (or unreadable as a refusal).
    SourceMissing,
    /// The destination already holds DIFFERENT bytes at the
    /// pinned path: the no-clobber refusal (never an overwrite).
    Conflict,
    /// What landed does not equal the source hash after our
    /// write (short/corrupt landing): our partial object is
    /// deleted, then this fails.
    DestinationVerify,
    /// Object-store failure (sanitized `<op>: <code>` token).
    Store(ObjectStoreError),
    /// Local/other I/O failure (message text only).
    Io(String),
}

impl StageError {
    /// The job-error fragment (mirror of `stage_file`'s strings
    /// where the local path has one).
    pub(crate) fn message(&self) -> String {
        match self {
            StageError::SourceChanged => "source file changed since scan".to_string(),
            StageError::SourceMissing => "source file is not verifiably present".to_string(),
            StageError::Conflict => "destination holds different bytes".to_string(),
            StageError::DestinationVerify => "destination copy verification failed".to_string(),
            StageError::Store(e) => format!("object store: {e}"),
            StageError::Io(m) => m.clone(),
        }
    }
}

/// One verified staged copy: the post-landing stat + hash
/// evidence the committer back-fills (for a copy) or compares
/// (for idempotent keeps).
pub(crate) struct StagedOutcome {
    pub size: u64,
    pub mtime_ns: i128,
    pub fingerprint: String,
    /// True only when this run wrote the destination bytes (a
    /// pre-existing identical copy is never cleaned up).
    pub wrote: bool,
}

/// One verified s3 object (stat + whole-object GET, single pin).
pub(crate) struct VerifiedObject {
    pub hash: String,
    pub size: u64,
    pub mtime_ns: i128,
    pub fingerprint: String,
    /// The version the GET was pinned to (`None` on unversioned
    /// buckets) — the copy stream uses the same pin so it serves
    /// exactly the bytes that were hashed.
    pub version_id: Option<String>,
}

/// Why byte verification against row expectations failed
/// (the plan-time verifier classes; mapped by the callers onto
/// their existing not-movable shapes).
pub(crate) enum VerifyFail {
    NotThere,
    Changed,
    Io(String),
}

/// Drain one `get_range` stream while computing the full `blake3`
/// hash and capturing the first/last 64 KB (the fingerprint
/// input). Returns `(hash_hex, total_bytes, head, tail)`.
async fn drain_hashing(
    mut stream: ObjectStream,
) -> Result<(String, u64, Vec<u8>, Vec<u8>), ObjectStoreError> {
    let mut hasher = blake3::Hasher::new();
    let mut total: u64 = 0;
    let mut head: Vec<u8> = Vec::new();
    let mut tail: Vec<u8> = Vec::new();
    loop {
        match poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
            Some(Ok(chunk)) => {
                hasher.update(&chunk);
                total += chunk.len() as u64;
                if head.len() < 65_536 {
                    let want = (65_536 - head.len()).min(chunk.len());
                    head.extend_from_slice(&chunk[..want]);
                }
                tail.extend_from_slice(&chunk);
                if tail.len() > 65_536 {
                    tail.drain(..tail.len() - 65_536);
                }
            }
            Some(Err(e)) => return Err(e),
            None => break,
        }
    }
    Ok((hasher.finalize().to_hex().to_string(), total, head, tail))
}

/// Stat + fully hash one s3 object (the destination/source
/// verifier both stage and verify use): the GET is pinned to the
/// stat-time `version_id`, so the returned hash is exactly the
/// pinned object's hash (`None` on unversioned buckets — the
/// single GET is then the point-in-time read, Slice 3's
/// documented approximation). `size`/`mtime_ns` come from the
/// same stat; `mtime_ns` is second-precision nanos (S3's
/// `LastModified` granularity — Slice 4's stored-mtime rule).
pub(crate) async fn verify_object(
    store: &dyn ObjectStore,
    bucket: &str,
    key: &str,
) -> Result<VerifiedObject, ObjectStoreError> {
    let meta = store.stat(bucket, key).await?;
    let version_id = meta.version_id.clone();
    let stream = store
        .get_range(bucket, key, ByteRange::Whole, version_id.as_deref())
        .await?;
    let (hash, total, head, tail) = drain_hashing(stream).await?;
    if total != meta.size {
        return Err(ObjectStoreError::Permanent(
            "object size changed during verify".to_string(),
        ));
    }
    let fingerprint = if meta.size > 65_536 {
        lgl_scanner::fingerprint_hash(meta.size, &head, Some(&tail))
    } else {
        lgl_scanner::fingerprint_hash(meta.size, &head, None)
    };
    let mtime_ns = meta
        .last_modified
        .map(|t| t.unix_timestamp_nanos())
        .unwrap_or(0);
    Ok(VerifiedObject {
        hash,
        size: meta.size,
        mtime_ns,
        fingerprint,
        version_id,
    })
}

/// Verify one s3 object against row expectations (the
/// plan-time source verifier for physical/copy, and transfer's
/// "verifiably under the destination" check): size must match,
/// and the stored hash (when present) must equal the computed
/// one. `NotFound`/`Forbidden` are `NotThere` (the identical
/// failure rule — never a distinct exists-but-forbidden
/// signal); other store failures are `Io` (retry); content
/// differences are `Changed`. Returns the verified object (the
/// caller reads `.hash`/`.version_id`).
pub(crate) async fn verify_s3_bytes(
    store: &dyn ObjectStore,
    bucket: &str,
    key: &str,
    expected_hash: Option<&str>,
    expected_size: i64,
) -> Result<VerifiedObject, VerifyFail> {
    let meta = match store.stat(bucket, key).await {
        Ok(m) => m,
        Err(ObjectStoreError::NotFound) => return Err(VerifyFail::NotThere),
        Err(ObjectStoreError::Forbidden) => return Err(VerifyFail::NotThere),
        Err(e) => return Err(VerifyFail::Io(e.to_string())),
    };
    if expected_size < 0 || meta.size != expected_size as u64 {
        return Err(VerifyFail::Changed);
    }
    let verified = verify_object(store, bucket, key)
        .await
        .map_err(|e| match e {
            ObjectStoreError::NotFound | ObjectStoreError::Forbidden => VerifyFail::NotThere,
            other => VerifyFail::Io(other.to_string()),
        })?;
    if verified.size != expected_size as u64 {
        return Err(VerifyFail::Changed);
    }
    if let Some(want) = expected_hash
        && want != verified.hash
    {
        return Err(VerifyFail::Changed);
    }
    Ok(verified)
}

/// Async put stream over a sync reader (a collfs `OpenedFile`
/// or the quarantine file): the reader is pumped on a
/// `spawn_blocking` thread through a bounded tokio channel (≤16
/// chunks in flight), which is the bridge the ADR's async spike
/// sanctions. One-shot, like every put body.
pub(crate) fn input_stream_from_reader(read: Box<dyn std::io::Read + Send>) -> InputStream {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, ObjectStoreError>>(16);
    tokio::task::spawn_blocking(move || {
        let mut read = read;
        let mut buf = vec![0u8; 65_536];
        loop {
            match read.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx
                        .blocking_send(Ok(bytes::Bytes::copy_from_slice(&buf[..n])))
                        .is_err()
                    {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.blocking_send(Err(ObjectStoreError::Other(format!("read: {e}"))));
                    break;
                }
            }
        }
    });
    Box::pin(ChanStream { rx })
}

struct ChanStream {
    rx: tokio::sync::mpsc::Receiver<Result<bytes::Bytes, ObjectStoreError>>,
}

impl Stream for ChanStream {
    type Item = Result<bytes::Bytes, ObjectStoreError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

/// Stream one object into a local collection via collfs
/// `write_stream` (NOREPLACE + fsync + atomic rename — the exact
/// local no-clobber primitive): the async store stream is pumped
/// through a bounded channel into a blocking reader on a
/// `spawn_blocking` thread, so no whole object is buffered.
/// `FsError::AlreadyExists` means a racing write won — the
/// caller re-reads + hash-compares like `stage_file` does.
pub(crate) async fn write_object_to_local(
    stream: ObjectStream,
    fs: &Arc<dyn lgl_collfs::SecureCollectionFs>,
    rel: &lgl_collfs::RelativePath,
) -> Result<u64, lgl_collfs::FsError> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<Result<bytes::Bytes, String>>(16);
    tokio::spawn(async move {
        let mut stream = stream;
        loop {
            match poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
                Some(Ok(chunk)) => {
                    if tx.send(Ok(chunk)).is_err() {
                        break;
                    }
                }
                Some(Err(e)) => {
                    let _ = tx.send(Err(e.to_string()));
                    break;
                }
                None => break,
            }
        }
    });
    let fs = Arc::clone(fs);
    let raw = rel.raw.clone();
    let norm = rel.norm.clone();
    tokio::task::spawn_blocking(move || {
        struct ChanRead {
            rx: std::sync::mpsc::Receiver<Result<bytes::Bytes, String>>,
            pending: Option<bytes::Bytes>,
            off: usize,
        }
        impl std::io::Read for ChanRead {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if out.is_empty() {
                    return Ok(0);
                }
                if let Some(p) = &self.pending {
                    let avail = &p[self.off..];
                    let n = avail.len().min(out.len());
                    out[..n].copy_from_slice(&avail[..n]);
                    self.off += n;
                    if self.off >= p.len() {
                        self.pending = None;
                        self.off = 0;
                    }
                    return Ok(n);
                }
                match self.rx.recv() {
                    Ok(Ok(chunk)) => {
                        let n = chunk.len().min(out.len());
                        out[..n].copy_from_slice(&chunk[..n]);
                        if n < chunk.len() {
                            self.pending = Some(chunk);
                            self.off = n;
                        }
                        Ok(n)
                    }
                    Ok(Err(e)) => Err(std::io::Error::other(e)),
                    Err(_) => Ok(0),
                }
            }
        }
        let rel = lgl_collfs::RelativePath::new(raw, norm);
        fs.write_stream(
            &rel,
            &mut ChanRead {
                rx,
                pending: None,
                off: 0,
            },
        )
    })
    .await
    .map_err(|e| lgl_collfs::FsError::Io(e.to_string()))?
}

/// The no-clobber s3-destination write (see module protocol):
/// existing-object keep/refuse first, then the probed
/// conditional or plain put, then the destination re-hash
/// verify. `write` carries the runtime probe cell (see
/// [`crate::object_store::WriteStore`]).
async fn put_no_clobber(
    write: &crate::object_store::WriteStore,
    bucket: &str,
    key: &str,
    input: InputStream,
    len: u64,
    source_hash: &str,
) -> Result<StagedOutcome, StageError> {
    let store: &dyn ObjectStore = write.store.as_ref();
    // Pre-existing object: idempotent keep or refuse — this arm
    // alone guards every object that predates us, on every
    // backend (the fallback's exactness).
    match verify_object(store, bucket, key).await {
        Ok(existing) => {
            if existing.hash == source_hash {
                return Ok(StagedOutcome {
                    size: existing.size,
                    mtime_ns: existing.mtime_ns,
                    fingerprint: existing.fingerprint,
                    wrote: false,
                });
            }
            return Err(StageError::Conflict);
        }
        Err(ObjectStoreError::NotFound) => {}
        Err(e) => return Err(StageError::Store(e)),
    }
    // Absent key (as of the stat above): write it through the
    // probed path.
    let conditional = write.conditional_write(bucket).await;
    let put_result = if conditional {
        store.put_if_absent(bucket, key, input, len).await
    } else {
        store.put(bucket, key, input, len).await
    };
    match put_result {
        Ok(_) => {}
        Err(ObjectStoreError::PreconditionFailed) => {
            // Lost a race between the stat and the put: the
            // winner's bytes are judged by hash (the pre-check
            // rule). Never delete here — the object is theirs.
            return match verify_object(store, bucket, key).await {
                Ok(existing) if existing.hash == source_hash => Ok(StagedOutcome {
                    size: existing.size,
                    mtime_ns: existing.mtime_ns,
                    fingerprint: existing.fingerprint,
                    wrote: false,
                }),
                Ok(_) => Err(StageError::Conflict),
                Err(e) => Err(StageError::Store(e)),
            };
        }
        Err(e) => {
            // The put consumed the stream and the landing state
            // is unknown: best-effort cleanup of OUR partial
            // object (delete is idempotent; a concurrent winner
            // committed after our stat would be judged by the
            // documented fallback window — conditional mode
            // closes that window entirely).
            let _ = store.delete(bucket, key).await;
            return Err(StageError::Store(e));
        }
    }
    // Verify what actually landed.
    let verified = match verify_object(store, bucket, key).await {
        Ok(v) => v,
        Err(e) => {
            let _ = store.delete(bucket, key).await;
            return Err(StageError::Store(e));
        }
    };
    if verified.hash != source_hash {
        let _ = store.delete(bucket, key).await;
        return Err(StageError::DestinationVerify);
    }
    Ok(StagedOutcome {
        size: verified.size,
        mtime_ns: verified.mtime_ns,
        fingerprint: verified.fingerprint,
        wrote: true,
    })
}

/// Source stat + hash for a local end (same checks as the sync
/// `stage_file`: regular + stored size + stored hash when
/// present). `stage_file` keeps its own copy so the untouched
/// local→local path stays byte-identical; this is its async
/// twin for mixed directions.
fn hash_local_source(
    fs: &dyn lgl_collfs::SecureCollectionFs,
    file: &lgl_storage::BookFileRow,
) -> Result<String, StageError> {
    use std::io::Read as _;
    let rel = lgl_collfs::RelativePath::new(file.rel_path_raw.clone(), file.rel_path_norm.clone());
    let meta = fs.stat(&rel).map_err(|e| match e {
        lgl_collfs::FsError::Io(m) => StageError::Io(format!("source stat failed: {m}")),
        _ => StageError::SourceMissing,
    })?;
    if !meta.is_regular_file || meta.len as i64 != file.size {
        return Err(StageError::SourceChanged);
    }
    let mut opened = fs
        .open_read(&rel)
        .map_err(|e| StageError::Io(format!("source open failed: {e}")))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = opened
            .read(&mut buf)
            .map_err(|e| StageError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let computed = hasher.finalize().to_hex().to_string();
    if let Some(stored) = &file.content_hash
        && stored != &computed
    {
        return Err(StageError::SourceChanged);
    }
    Ok(computed)
}

/// Stage one file's bytes `src` → `dst` (any direction except
/// local→local, whose sync path the caller keeps): source
/// stat+hash → no-clobber copy → destination re-hash. Returns
/// the destination stat + fingerprint the committer
/// back-fills. `dst_write` is the resolved write store when the
/// destination is s3 (the conditional-write probe cell); the
/// caller keeps the fallback (`None`) only for local
/// destinations.
pub(crate) async fn stage_file_backends(
    src: &StageEnd,
    dst: &StageEnd,
    file: &lgl_storage::BookFileRow,
    dest_rel: &lgl_collfs::RelativePath,
    dst_write: Option<&crate::object_store::WriteStore>,
) -> Result<StagedOutcome, StageError> {
    // 1. Source hash (never re-home changed bytes).
    let (source_hash, source_pin): (String, Option<String>) = match src {
        StageEnd::Local(fs) => (hash_local_source(&**fs, file)?, None),
        StageEnd::S3 {
            store,
            bucket,
            prefix,
        } => {
            let key = lgl_s3::object_key(prefix, &file.rel_path_norm);
            let verified = verify_s3_bytes(
                &**store,
                bucket,
                &key,
                file.content_hash.as_deref(),
                file.size,
            )
            .await
            .map_err(|f| match f {
                VerifyFail::NotThere => StageError::SourceMissing,
                VerifyFail::Changed => StageError::SourceChanged,
                VerifyFail::Io(m) => StageError::Io(m),
            })?;
            (verified.hash, verified.version_id)
        }
    };
    // 2. Copy + verify.
    match dst {
        StageEnd::Local(dst_fs) => {
            // Source is s3 here (local→local keeps the sync path).
            let StageEnd::S3 {
                store,
                bucket,
                prefix,
            } = src
            else {
                return Err(StageError::Io(
                    "local-to-local staging is the sync path".to_string(),
                ));
            };
            let src_key = lgl_s3::object_key(prefix, &file.rel_path_norm);
            // Parent directories for nested destination paths
            // (the sync `stage_file` does the same before its
            // `write_stream`; collfs temp+rename needs the
            // directory to exist).
            if let Some((parent, _)) = dest_rel.raw.rsplit_once('/')
                && !parent.is_empty()
            {
                dst_fs
                    .create_dir_all(&lgl_collfs::RelativePath::new(
                        parent.to_string(),
                        parent.to_string(),
                    ))
                    .map_err(|e| StageError::Io(format!("destination directory failed: {e}")))?;
            }
            // Idempotent keep: an identical landed copy stays.
            let mut wrote = false;
            match dst_fs.stat(dest_rel) {
                Ok(_) => {
                    let hash = {
                        let mut opened = dst_fs
                            .open_read(dest_rel)
                            .map_err(|e| StageError::Io(format!("destination open failed: {e}")))?;
                        let mut h = blake3::Hasher::new();
                        {
                            use std::io::Read as _;
                            let mut buf = vec![0u8; 1024 * 1024];
                            loop {
                                let n = opened
                                    .read(&mut buf)
                                    .map_err(|e| StageError::Io(e.to_string()))?;
                                if n == 0 {
                                    break;
                                }
                                h.update(&buf[..n]);
                            }
                        }
                        h.finalize().to_hex().to_string()
                    };
                    if hash != source_hash {
                        return Err(StageError::Conflict);
                    }
                }
                Err(lgl_collfs::FsError::NotFound) => {
                    let stream = store
                        .get_range(bucket, &src_key, ByteRange::Whole, source_pin.as_deref())
                        .await
                        .map_err(StageError::Store)?;
                    match write_object_to_local(stream, dst_fs, dest_rel).await {
                        Ok(_) => wrote = true,
                        Err(lgl_collfs::FsError::AlreadyExists) => {
                            // Lost a race with a local writer:
                            // re-read + compare, like `stage_file`.
                            let mut opened = dst_fs.open_read(dest_rel).map_err(|e| {
                                StageError::Io(format!("destination open failed: {e}"))
                            })?;
                            let mut h = blake3::Hasher::new();
                            {
                                use std::io::Read as _;
                                let mut buf = vec![0u8; 1024 * 1024];
                                loop {
                                    let n = opened
                                        .read(&mut buf)
                                        .map_err(|e| StageError::Io(e.to_string()))?;
                                    if n == 0 {
                                        break;
                                    }
                                    h.update(&buf[..n]);
                                }
                            }
                            if h.finalize().to_hex().to_string() != source_hash {
                                return Err(StageError::Conflict);
                            }
                        }
                        Err(e) => {
                            return Err(StageError::Io(format!("destination copy failed: {e}")));
                        }
                    }
                }
                Err(e) => return Err(StageError::Io(format!("destination stat failed: {e}"))),
            }
            // Re-hash what landed + fingerprint (the sync local
            // tail, verbatim).
            let mut landed = dst_fs
                .open_read(dest_rel)
                .map_err(|e| StageError::Io(format!("destination open failed: {e}")))?;
            let mut h = blake3::Hasher::new();
            {
                use std::io::Read as _;
                let mut buf = vec![0u8; 1024 * 1024];
                loop {
                    let n = landed
                        .read(&mut buf)
                        .map_err(|e| StageError::Io(e.to_string()))?;
                    if n == 0 {
                        break;
                    }
                    h.update(&buf[..n]);
                }
            }
            if h.finalize().to_hex().to_string() != source_hash {
                let _ = dst_fs.remove_file(dest_rel);
                return Err(StageError::DestinationVerify);
            }
            let dst_meta = dst_fs
                .stat(dest_rel)
                .map_err(|e| StageError::Io(format!("destination stat failed: {e}")))?;
            let mut verify = dst_fs
                .open_read(dest_rel)
                .map_err(|e| StageError::Io(format!("destination open failed: {e}")))?;
            let fp = lgl_scanner::fingerprint(&mut verify, dst_meta.len)
                .map_err(|e| StageError::Io(e.to_string()))?;
            Ok(StagedOutcome {
                size: dst_meta.len,
                mtime_ns: dst_meta.mtime_ns,
                fingerprint: fp,
                wrote,
            })
        }
        StageEnd::S3 { bucket, prefix, .. } => {
            let write = dst_write.expect("s3 destination requires the write store");
            let dst_key = lgl_s3::object_key(prefix, &dest_rel.norm);
            let input = match src {
                StageEnd::Local(fs) => {
                    let rel = lgl_collfs::RelativePath::new(
                        file.rel_path_raw.clone(),
                        file.rel_path_norm.clone(),
                    );
                    let opened = fs
                        .open_read(&rel)
                        .map_err(|e| StageError::Io(format!("source open failed: {e}")))?;
                    input_stream_from_reader(Box::new(opened))
                }
                StageEnd::S3 {
                    store,
                    bucket: src_bucket,
                    prefix: src_prefix,
                } => {
                    let src_key = lgl_s3::object_key(src_prefix, &file.rel_path_norm);
                    store
                        .get_range(
                            src_bucket,
                            &src_key,
                            ByteRange::Whole,
                            source_pin.as_deref(),
                        )
                        .await
                        .map_err(StageError::Store)?
                }
            };
            put_no_clobber(
                write,
                bucket,
                &dst_key,
                input,
                file.size as u64,
                &source_hash,
            )
            .await
        }
    }
}

/// Unique flat placement for an upload into an s3 collection
/// (the s3 twin of `upload_import::place_file`): try
/// `<stem>.<ext>`, then `-1`, `-2`, … A destination object with
/// the SAME bytes is kept (idempotent post-crash retry); one
/// with different bytes takes the next suffix (never an
/// overwrite); the DB unique fast-path is checked first exactly
/// like the local placement. Returns `(raw, norm, outcome)`.
pub(crate) async fn place_upload_s3(
    db: &lgl_storage::Db,
    write: &crate::object_store::WriteStore,
    bucket: &str,
    prefix: &str,
    coll: &lgl_storage::CollectionRow,
    validated: &crate::upload_validate::ValidatedUpload,
    stem: &str,
) -> Result<(String, String, StagedOutcome), StageError> {
    let base = crate::upload_validate::dest_rel_path(stem, validated.format);
    let stem_only = stem.to_string();
    let ext = validated.format.as_str().to_string();
    let mut attempt: u32 = 0;
    loop {
        let candidate = if attempt == 0 {
            base.clone()
        } else {
            format!("{stem_only}-{attempt}.{ext}")
        };
        attempt += 1;
        if attempt > 100 {
            return Err(StageError::Io("no free destination name".to_string()));
        }
        let norm: String = {
            use unicode_normalization::UnicodeNormalization;
            candidate.nfc().collect()
        };
        if db
            .file_at_path(coll.id, &candidate)
            .await
            .is_ok_and(|v| v.is_some())
            || db
                .file_at_norm(coll.id, &norm)
                .await
                .is_ok_and(|v| v.is_some())
        {
            continue;
        }
        let key = lgl_s3::object_key(prefix, &norm);
        // Fresh stream per attempt (a failed put consumes it).
        let quarantine = std::fs::File::open(&validated.quarantine_path)
            .map_err(|e| StageError::Io(format!("quarantine read failed: {e}")))?;
        let input = input_stream_from_reader(Box::new(quarantine));
        match put_no_clobber(
            write,
            bucket,
            &key,
            input,
            validated.size,
            &validated.content_hash,
        )
        .await
        {
            Ok(outcome) => return Ok((candidate, norm, outcome)),
            Err(StageError::Conflict) => continue,
            Err(e) => return Err(e),
        }
    }
}
