//! S3 write-path staging helpers (async counterpart of `physical::stage_file`, `s3` feature only).
//! Source hash-verify → no-clobber copy → dest re-hash → caller commits; single streamed PUT (cap « S3 limit).
//! Hashes/fingerprints from scanner constructions so rows converge across backends.

use std::future::poll_fn;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures_core::Stream;
use lgl_s3::{ByteRange, InputStream, ObjectStore, ObjectStoreError, ObjectStream};

/// One staged-transfer end: local handle, or s3 bucket + prefix (`<prefix>/<norm>` key).
pub(crate) enum StageEnd {
    Local(Arc<dyn lgl_collfs::SecureCollectionFs>),
    S3 {
        store: Arc<dyn ObjectStore>,
        bucket: String,
        prefix: String,
    },
}

/// Staged-write failure (sanitized strings only — never bucket/key/credentials).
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

/// One verified staged copy (post-landing stat + hash evidence).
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
    /// Version the GET was pinned to (`None` unversioned); copy stream uses same pin.
    pub version_id: Option<String>,
}

/// Byte-verification failure against row expectations.
pub(crate) enum VerifyFail {
    NotThere,
    Changed,
    Io(String),
}

/// Hash a `get_range` stream, capturing first/last 64 KB for fingerprint.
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

/// Stat + hash one s3 object; GET pinned to stat `version_id`. `mtime_ns` is second-precision (S3 `LastModified`).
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

/// Verify an s3 object against row expectations; `NotFound`/`Forbidden` → `NotThere` (identical-failure rule).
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

/// Async put stream over a sync reader (bounded channel on `spawn_blocking`).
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

/// Stream one object into a local collection via `write_stream` (NOREPLACE); `AlreadyExists` = racing write won.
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

/// No-clobber s3-destination write: existing-object keep/refuse, probed conditional/plain put, dest re-hash.
async fn put_no_clobber(
    write: &crate::object_store::WriteStore,
    bucket: &str,
    key: &str,
    input: InputStream,
    len: u64,
    source_hash: &str,
) -> Result<StagedOutcome, StageError> {
    let store: &dyn ObjectStore = write.store.as_ref();
    // Pre-existing object: idempotent keep or refuse (guards all pre-existing objects on every backend).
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
    let conditional = write.conditional_write(bucket).await;
    let put_result = if conditional {
        store.put_if_absent(bucket, key, input, len).await
    } else {
        store.put(bucket, key, input, len).await
    };
    match put_result {
        Ok(_) => {}
        Err(ObjectStoreError::PreconditionFailed) => {
            // Lost race: winner judged by hash. Never delete here.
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
            // Unknown landing state: best-effort cleanup of OUR partial object.
            let _ = store.delete(bucket, key).await;
            return Err(StageError::Store(e));
        }
    }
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

/// Source stat + hash for a local end (async twin of sync `stage_file` checks).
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

/// Stage `src` → `dst` (except local→local): source hash → no-clobber copy → dest re-hash, returning dest stat + fingerprint.
pub(crate) async fn stage_file_backends(
    src: &StageEnd,
    dst: &StageEnd,
    file: &lgl_storage::BookFileRow,
    dest_rel: &lgl_collfs::RelativePath,
    dst_write: Option<&crate::object_store::WriteStore>,
) -> Result<StagedOutcome, StageError> {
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

/// Unique flat s3 placement for uploads: same-bytes keep (idempotent retry), different bytes → next suffix.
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
