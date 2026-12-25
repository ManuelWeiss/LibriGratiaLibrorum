//! S3 scan orchestration (ADR-0004 D2-A, Slice 4).
//!
//! The parse/commit pipeline is reused unchanged (same
//! `ParsedFile` shape, same `commit_scan`); only the byte
//! sources change. All S3 I/O is direct `.await` against the
//! [`lgl_s3::ObjectStore`] (ADR's async spike: no blocking
//! inline, no `Handle::block_on`). Per-file bytes are fetched
//! once per phase and held in memory so the sync `Read`/`Seek`
//! handlers (`Handler::extract_metadata` et al., which already
//! accept any `Read + Seek`) see exactly the object version
//! discovered by `stat`:
//!
//! - `stat` pins (`version_id` from the discovery `stat`).
//!   Every GET below passes that pin, so one scan sees one
//!   snapshot even if the object is overwritten mid-scan. On
//!   unversioned buckets the pin is `None` and each GET is the
//!   point-in-time read (Slice 3's documented approximation).
//! - Fingerprint: ranged GETs (head / tail 64 KB) hashed with
//!   the SAME `Hasher` sequence as `fingerprint.rs`, so the
//!   stored fingerprint format is identical across backends
//!   (move detection compares fingerprints, never etags).
//! - Parse/hash: one whole-object GET buffered to a `Vec`;
//!   metadata/cover run over a `Cursor` (exact `Read + Seek`
//!   parity), the full hash is `blake3` over the same bytes.
//!   Fetching once (instead of the local three opens) is
//!   equivalent under the version pin.
//!
//! Warning strings and outcome rules mirror `parse.rs` /
//! `scan.rs` exactly (same prefixes), so CLI output and
//! missing-marking gating behave identically to a local scan.

use crate::books::{book_title, file_payload, link_metadata, store_cover};
use crate::classify::{Candidate, ParsedFile, handler_for};
use crate::discover_s3::discover_s3;
use crate::scan::{ExistingMaps, FreshSeen, emit_progress};
use crate::scan_commit::commit_scan;
use crate::types::{ScanError, ScanOptions, ScanOutcome, ScanPhase, ScanProgress, ScanReport};
use lgl_core::FileFormat;
use lgl_formats::{FormatError, RawMetadata, sort_key};
use lgl_s3::{ByteRange, ObjectStore};
use lgl_storage::{Db, Tx};
use std::collections::{HashMap, HashSet};
use std::future::poll_fn;

const HEAD_TAIL_PROBE: u64 = 65_536;

/// Shared fingerprint hash: `blake3(size_le || head || tail?)`.
/// `tail` is `None` when `size <= 64 KB` (matches
/// `fingerprint.rs` exactly). Both the ranged probe and the
/// buffered parse call this, so the two fingerprints agree.
fn fingerprint_hash(size: u64, head: &[u8], tail: Option<&[u8]>) -> String {
    let mut h = blake3::Hasher::new();
    h.update(&size.to_le_bytes());
    h.update(head);
    if let Some(t) = tail {
        h.update(t);
    }
    format!("{size:x}:{}", h.finalize().to_hex())
}

/// Drain one `get_range` stream into memory.
async fn collect_range(
    store: &dyn ObjectStore,
    bucket: &str,
    key: &str,
    range: ByteRange,
    version_id: Option<&str>,
) -> Result<Vec<u8>, ScanError> {
    let mut stream = store
        .get_range(bucket, key, range, version_id)
        .await
        .map_err(|e| ScanError::Io(e.to_string()))?;
    let mut out = Vec::new();
    loop {
        let item = poll_fn(|cx| stream.as_mut().poll_next(cx)).await;
        match item {
            Some(Ok(chunk)) => out.extend_from_slice(&chunk),
            Some(Err(e)) => return Err(ScanError::Io(e.to_string())),
            None => break,
        }
    }
    Ok(out)
}

/// One whole-object GET, verified against the discovered size.
/// A length mismatch means the object changed between `stat`
/// and this GET (unversioned bucket): fail like a fingerprint
/// error so the caller warns and retries next scan.
async fn fetch_whole(
    store: &dyn ObjectStore,
    bucket: &str,
    key: &str,
    version_id: Option<&str>,
    expected_size: u64,
) -> Result<Vec<u8>, ScanError> {
    let bytes = collect_range(store, bucket, key, ByteRange::Whole, version_id).await?;
    if bytes.len() as u64 != expected_size {
        return Err(ScanError::Io(
            "s3 get: size changed during scan".to_string(),
        ));
    }
    Ok(bytes)
}

/// Ranged fingerprint probe (size + head/tail 64 KB `blake3`),
/// byte-identical to `fingerprint.rs` for the same bytes.
async fn s3_fingerprint(
    store: &dyn ObjectStore,
    bucket: &str,
    key: &str,
    size: u64,
    version_id: Option<&str>,
) -> Result<String, ScanError> {
    if size == 0 {
        return Ok(fingerprint_hash(0, &[], None));
    }
    if size <= HEAD_TAIL_PROBE {
        let head = collect_range(
            store,
            bucket,
            key,
            ByteRange::Inclusive {
                start: 0,
                end: size - 1,
            },
            version_id,
        )
        .await?;
        if head.len() as u64 != size {
            return Err(ScanError::Io(
                "s3 get: size changed during scan".to_string(),
            ));
        }
        return Ok(fingerprint_hash(size, &head, None));
    }
    let head = collect_range(
        store,
        bucket,
        key,
        ByteRange::Inclusive {
            start: 0,
            end: HEAD_TAIL_PROBE - 1,
        },
        version_id,
    )
    .await?;
    let tail = collect_range(
        store,
        bucket,
        key,
        ByteRange::Inclusive {
            start: size - HEAD_TAIL_PROBE,
            end: size - 1,
        },
        version_id,
    )
    .await?;
    if head.len() as usize != HEAD_TAIL_PROBE as usize
        || tail.len() as usize != HEAD_TAIL_PROBE as usize
    {
        return Err(ScanError::Io(
            "s3 get: size changed during scan".to_string(),
        ));
    }
    Ok(fingerprint_hash(size, &head, Some(&tail)))
}

/// Buffered fingerprint over already-fetched bytes (the parse
/// path): the same [`fingerprint_hash`] as the ranged probe, so
/// a re-PUT with identical head/tail verifies identically.
fn buffered_fingerprint(bytes: &[u8], size: u64) -> String {
    if bytes.len() as u64 != size {
        // Callers verify the length against `size` before this
        // (fetch_whole check); a mismatch here means a short
        // in-memory slice — hash what we have (the caller treats
        // the mismatch as a size error, never a false match,
        // because `size` is already mixed into the hash).
        return fingerprint_hash(size, bytes, None);
    }
    if size <= HEAD_TAIL_PROBE {
        fingerprint_hash(size, bytes, None)
    } else {
        let (head, rest) = bytes.split_at(HEAD_TAIL_PROBE as usize);
        let tail = &rest[rest.len() - HEAD_TAIL_PROBE as usize..];
        fingerprint_hash(size, head, Some(tail))
    }
}

/// Full content hash over the buffered bytes (`blake3` streaming
/// vs one-shot agree: same hex as `full_hash` over the file).
fn buffered_full_hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// Content probing over the buffered head (magic wins over the
/// extension, exactly like `detect_format`).
fn detect_format_bytes(
    bytes: &[u8],
    raw: &str,
    limits: &lgl_formats::ParseLimits,
) -> Option<FileFormat> {
    use lgl_formats::{EpubHandler, FormatHandler, MobiHandler};
    let head = &bytes[..bytes.len().min(4096)];
    if EpubHandler::new(limits.clone()).probe(head) {
        return Some(FileFormat::Epub);
    }
    if MobiHandler::new(limits.clone()).probe(head) {
        return match crate::classify::format_of(raw) {
            Some(FileFormat::Azw3) => Some(FileFormat::Azw3),
            _ => Some(FileFormat::Mobi),
        };
    }
    None
}

/// Parse a brand-new S3 file (mirrors `parse::parse_new`).
/// Returns None when the file must be retried later (parse
/// failure); DRM files get a stub entry so they are not retried.
pub(crate) async fn parse_new_s3(
    store: &dyn ObjectStore,
    bucket: &str,
    cand: &Candidate,
    fp: &str,
    opts: &ScanOptions,
    rep: &mut ScanReport,
) -> Result<Option<ParsedFile>, ScanError> {
    let Some(key) = cand.s3_key.as_deref() else {
        rep.warnings
            .push(format!("cannot open {}: missing s3 key", cand.raw));
        return Ok(None);
    };
    let bytes =
        match fetch_whole(store, bucket, key, cand.s3_version_id.as_deref(), cand.size).await {
            Ok(b) => b,
            Err(ScanError::Io(e)) if e == "object not found" => return Ok(None),
            Err(ScanError::Io(e)) => {
                rep.warnings.push(format!("cannot open {}: {e}", cand.raw));
                return Ok(None);
            }
            Err(e) => {
                rep.warnings.push(format!("cannot open {}: {e}", cand.raw));
                return Ok(None);
            }
        };
    let format = match detect_format_bytes(&bytes, &cand.raw, &opts.parse_limits) {
        Some(f) => f,
        None => {
            rep.warnings
                .push(format!("unrecognized file format: {}", cand.raw));
            return Ok(None);
        }
    };
    let handler = handler_for(format, &opts.parse_limits);
    // Hash the SAME buffered bytes (equivalent to the local
    // fresh-open hash under the version pin), then move the
    // buffer into the cursor (no whole-file clone).
    let hash = buffered_full_hash(&bytes);
    let mut cursor = std::io::Cursor::new(bytes);
    let parsed = match handler.extract_metadata(&mut cursor) {
        Ok(md) => md,
        Err(FormatError::Drm) => {
            rep.warnings
                .push(format!("DRM-protected, metadata skipped: {}", cand.raw));
            RawMetadata {
                title: None,
                creators: Vec::new(),
                language: None,
                publisher: None,
                description: None,
                identifiers: Vec::new(),
                subjects: Vec::new(),
                series: None,
                series_index: None,
            }
        }
        Err(e) => {
            rep.warnings.push(format!("cannot parse {}: {e}", cand.raw));
            return Ok(None);
        }
    };
    let cover = match handler.extract_cover(&mut cursor) {
        Ok(c) => c,
        Err(e) => {
            rep.warnings
                .push(format!("cover failed for {}: {e}", cand.raw));
            None
        }
    };
    Ok(Some(ParsedFile {
        raw: cand.raw.clone(),
        norm: cand.norm.clone(),
        size: cand.size,
        mtime_ns: cand.mtime_ns as i64,
        fingerprint: fp.to_string(),
        content_hash: hash,
        format,
        metadata: parsed,
        cover,
    }))
}

/// Re-parse a changed or reappeared S3 file (mirrors
/// `parse::refresh_changed`).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn refresh_changed_s3(
    tx: &mut Tx<'_>,
    store: &dyn ObjectStore,
    bucket: &str,
    row: &lgl_storage::BookFileRow,
    cand: &Candidate,
    opts: &ScanOptions,
    rep: &mut ScanReport,
    restored: bool,
) -> Result<(), ScanError> {
    let Some(key) = cand.s3_key.as_deref() else {
        rep.warnings
            .push(format!("cannot open {}: missing s3 key", cand.raw));
        rep.outcome = ScanOutcome::CompletedWithWarnings;
        return Ok(());
    };
    let bytes =
        match fetch_whole(store, bucket, key, cand.s3_version_id.as_deref(), cand.size).await {
            Ok(b) => b,
            Err(ScanError::Io(e)) if e == "object not found" => return Ok(()),
            Err(ScanError::Io(e)) => {
                rep.warnings.push(format!("cannot open {}: {e}", cand.raw));
                rep.outcome = ScanOutcome::CompletedWithWarnings;
                return Ok(());
            }
            Err(e) => {
                rep.warnings.push(format!("cannot open {}: {e}", cand.raw));
                rep.outcome = ScanOutcome::CompletedWithWarnings;
                return Ok(());
            }
        };
    let format = match detect_format_bytes(&bytes, &cand.raw, &opts.parse_limits) {
        Some(f) => f,
        None => {
            rep.warnings
                .push(format!("unrecognized file format: {}", cand.raw));
            return Ok(());
        }
    };
    let handler = handler_for(format, &opts.parse_limits);
    let fp = buffered_fingerprint(&bytes, cand.size);
    let hash = buffered_full_hash(&bytes);
    let mut cursor = std::io::Cursor::new(bytes);
    let parsed = match handler.extract_metadata(&mut cursor) {
        Ok(md) => md,
        Err(FormatError::Drm) => {
            rep.warnings
                .push(format!("DRM-protected, metadata skipped: {}", cand.raw));
            return Ok(());
        }
        Err(e) => {
            rep.warnings.push(format!("cannot parse {}: {e}", cand.raw));
            return Ok(());
        }
    };
    let book = tx.get_book(row.book_id).await?;
    let title = book_title(&parsed.title, &cand.raw, opts.parse_limits.max_field_len);
    tx.update_book_metadata(
        book.id,
        &title,
        &sort_key(&title),
        parsed.series.as_deref(),
        parsed.series_index,
        parsed.publisher.as_deref(),
        parsed.language.as_deref(),
        parsed.description.as_deref(),
    )
    .await?;
    link_metadata(&mut *tx, book.id, &parsed).await?;
    tx.refresh_file(row.id, cand.size as i64, cand.mtime_ns as i64, &fp)
        .await?;
    if row.format != format.as_str() {
        tx.update_file_format(row.id, format.as_str()).await?;
    }
    tx.set_file_hash(row.id, &hash).await?;
    if restored {
        tx.set_file_present(row.id).await?;
        tx.outbox_emit("file.restored", &file_payload(row.id, book.id))
            .await?;
        rep.restored += 1;
    } else {
        tx.outbox_emit("file.changed", &file_payload(row.id, book.id))
            .await?;
        rep.updated += 1;
    }
    if let Ok(Some(cover)) = handler.extract_cover(&mut cursor) {
        let _ = store_cover(&mut *tx, &opts.cache_dir, book.id, row.id, &cover, rep).await;
    }
    Ok(())
}

/// Full-text hook for S3 (mirrors `scan::index_collection`):
/// fetch the EPUB through the store and index its chunks.
/// Failures warn (file id only) and are swallowed.
async fn index_collection_s3(
    collection_id: i64,
    db: &Db,
    store: &dyn ObjectStore,
    bucket: &str,
    prefix: &str,
    opts: &ScanOptions,
    rep: &mut ScanReport,
) {
    use lgl_formats::{chunk_sections, extract_epub_text};
    let rows = match db.list_files_by_collection(collection_id).await {
        Ok(r) => r,
        Err(e) => {
            rep.warnings
                .push(format!("full-text index listing failed: {e}"));
            return;
        }
    };
    let present_epubs: Vec<_> = rows
        .into_iter()
        .filter(|r| r.format == "epub" && r.status == "present")
        .collect();
    let total_index = present_epubs.len();
    for (i, row) in present_epubs.into_iter().enumerate() {
        emit_progress(
            opts,
            ScanProgress {
                phase: ScanPhase::Index,
                done: i,
                total: total_index,
                current: Some(row.rel_path_raw.clone()),
            },
        );
        let identity = opts.embedder.as_ref().map(|e| e.embedding_identity());
        let state = db.chunk_state(row.id).await.unwrap_or_default();
        let fp_matches = state
            .as_ref()
            .and_then(|s| s.fingerprint.clone())
            .as_deref()
            == Some(row.fingerprint.as_str());
        let id_matches = match (
            &identity,
            state.as_ref().and_then(|s| s.embedding_identity.clone()),
        ) {
            (None, _) => true,
            (Some(want), Some(got)) => want == &got,
            (Some(_), None) => false,
        };
        if fp_matches && id_matches {
            continue;
        }
        let key = lgl_s3::object_key(prefix, &row.rel_path_norm);
        let bytes = match fetch_whole(store, bucket, &key, None, row.size as u64).await {
            Ok(b) => b,
            Err(e) => {
                rep.warnings
                    .push(format!("full-text index failed for file {}: {e}", row.id));
                continue;
            }
        };
        let mut cursor = std::io::Cursor::new(bytes);
        let sections = match extract_epub_text(&mut cursor, &opts.parse_limits) {
            Ok(s) => s,
            Err(e) => {
                rep.warnings
                    .push(format!("full-text index failed for file {}: {e}", row.id));
                continue;
            }
        };
        let chunks: Vec<lgl_storage::TextChunk> = chunk_sections(&sections)
            .into_iter()
            .map(|c| lgl_storage::TextChunk {
                chapter_title: c.chapter_title,
                location: c.location,
                chunk_index: c.chunk_index,
                content: c.content,
            })
            .collect();
        let embeddings: Option<Vec<Vec<f32>>> = match (&opts.embedder, chunks.is_empty()) {
            (Some(p), false) => {
                let contents: Vec<String> = chunks.iter().map(|c| c.content.clone()).collect();
                match p.embed_documents(&contents).await {
                    Ok(v) => Some(v),
                    Err(e) => {
                        rep.warnings.push(format!(
                            "embedding failed for file {}: {e} (text-only index kept)",
                            row.id
                        ));
                        None
                    }
                }
            }
            _ => None,
        };
        let identity_ref = identity.as_deref();
        let embeddings_ref = embeddings.as_deref();
        let (embeddings_ref, identity_ref) = match embeddings {
            Some(_) => (embeddings_ref, identity_ref),
            None => (None, None),
        };
        if let Err(e) = db
            .index_file_chunks_with_vectors(
                row.id,
                &row.fingerprint,
                &chunks,
                embeddings_ref,
                identity_ref,
            )
            .await
        {
            rep.warnings
                .push(format!("full-text index failed for file {}: {e}", row.id));
        }
    }
}

/// Run one S3 scan (mirrors `run_scan`): list-based discovery,
/// the SAME ported change rule, the SAME commit. The quick-path
/// difference is the only S3-specific rule: `size` + second-
/// precision `mtime_ns` alone cannot prove "unchanged" (a
/// same-second, same-size re-PUT shares both), so when the
/// plain port would `touch`, the scan first verifies the
/// ranged fingerprint. A version/etag change therefore always
/// triggers a fingerprint; the fingerprint decides (identical
/// bytes re-PUT = touch, new bytes = updated). Cost: one
/// ranged probe per unchanged file per scan (reported
/// wall-time in STATUS); `deep` scans skip the probe and are
/// identical to local.
pub(crate) async fn run_scan_s3(
    db: &Db,
    coll: &lgl_storage::CollectionRow,
    store: &dyn ObjectStore,
    bucket: &str,
    prefix: &str,
    opts: &ScanOptions,
    generation: i64,
) -> Result<ScanReport, ScanError> {
    let mut rep = ScanReport {
        collection: coll.name.clone(),
        outcome: ScanOutcome::Completed,
        generation,
        ..Default::default()
    };
    let (candidates, walk_ok, stat_failed) =
        discover_s3(store, bucket, prefix, &opts.ignore_patterns, &mut rep).await;
    if !walk_ok {
        rep.outcome = ScanOutcome::CompletedWithWarnings;
    }
    emit_progress(
        opts,
        ScanProgress {
            phase: ScanPhase::Walk,
            done: 0,
            total: candidates.len(),
            current: None,
        },
    );

    let rows = db.list_files_by_collection(coll.id).await?;
    let mut existing = ExistingMaps {
        by_raw: HashMap::new(),
        by_norm: HashMap::new(),
    };
    for row in rows {
        existing.by_norm.insert(row.rel_path_norm.clone(), row.id);
        existing.by_raw.insert(row.rel_path_raw.clone(), row);
    }
    let marks: std::collections::HashSet<(String, String)> = db
        .list_transferred_marks(coll.id)
        .await?
        .into_iter()
        .map(|m| (m.rel_path_raw, m.content_hash))
        .collect();

    let mut tx = db.transaction().await?;
    tx.outbox_emit(
        "scan.started",
        &format!(
            "{{\"collection_id\":{},\"generation\":{generation}}}",
            coll.id
        ),
    )
    .await?;

    let mut seen: HashSet<String> = HashSet::new();
    let mut fresh: Vec<ParsedFile> = Vec::new();

    let total_candidates = candidates.len();
    for (i, cand) in candidates.iter().enumerate() {
        emit_progress(
            opts,
            ScanProgress {
                phase: ScanPhase::Scan,
                done: i,
                total: total_candidates,
                current: Some(cand.raw.clone()),
            },
        );
        if let Some(other_id) = existing.by_norm.get(&cand.norm) {
            let other = existing.by_raw.values().find(|r| r.id == *other_id);
            if other.map(|r| r.rel_path_raw.as_str()) != Some(cand.raw.as_str()) {
                rep.warnings.push(format!(
                    "unicode collision, skipping {} (collides with stored path)",
                    cand.raw
                ));
                rep.outcome = ScanOutcome::CompletedWithWarnings;
                continue;
            }
        }
        match existing.by_raw.get(&cand.raw) {
            None => {
                let Some(key) = cand.s3_key.as_deref() else {
                    rep.warnings
                        .push(format!("cannot fingerprint {}: missing s3 key", cand.raw));
                    rep.outcome = ScanOutcome::CompletedWithWarnings;
                    continue;
                };
                let fp = match s3_fingerprint(
                    store,
                    bucket,
                    key,
                    cand.size,
                    cand.s3_version_id.as_deref(),
                )
                .await
                {
                    Ok(f) => f,
                    Err(e) => {
                        rep.warnings
                            .push(format!("cannot fingerprint {}: {e}", cand.raw));
                        rep.outcome = ScanOutcome::CompletedWithWarnings;
                        continue;
                    }
                };
                match parse_new_s3(store, bucket, cand, &fp, opts, &mut rep).await? {
                    Some(p) => {
                        if marks.contains(&(p.raw.clone(), p.content_hash.clone())) {
                            continue;
                        }
                        fresh.push(p);
                    }
                    None => {
                        // Parse failed or deferred: leave untracked so the
                        // next scan retries. Not counted as seen.
                    }
                }
            }
            Some(row) => {
                seen.insert(cand.raw.clone());
                if row.status == "missing" {
                    refresh_changed_s3(&mut tx, store, bucket, row, cand, opts, &mut rep, true)
                        .await?;
                } else if opts.deep
                    || row.size != cand.size as i64
                    || row.mtime_ns != cand.mtime_ns as i64
                {
                    refresh_changed_s3(&mut tx, store, bucket, row, cand, opts, &mut rep, false)
                        .await?;
                } else {
                    // Size + second-precision mtime match: verify the
                    // content fingerprint before touching. A version/etag
                    // change without a size/mtime change (same-second
                    // re-PUT) is indistinguishable without this probe.
                    let Some(key) = cand.s3_key.as_deref() else {
                        rep.warnings
                            .push(format!("cannot fingerprint {}: missing s3 key", cand.raw));
                        rep.outcome = ScanOutcome::CompletedWithWarnings;
                        continue;
                    };
                    match s3_fingerprint(
                        store,
                        bucket,
                        key,
                        cand.size,
                        cand.s3_version_id.as_deref(),
                    )
                    .await
                    {
                        Ok(fp) if fp == row.fingerprint => {
                            tx.touch_file(row.id).await?;
                        }
                        Ok(_) => {
                            refresh_changed_s3(
                                &mut tx, store, bucket, row, cand, opts, &mut rep, false,
                            )
                            .await?;
                        }
                        Err(e) => {
                            rep.warnings
                                .push(format!("cannot fingerprint {}: {e}", cand.raw));
                            rep.outcome = ScanOutcome::CompletedWithWarnings;
                            continue;
                        }
                    }
                }
            }
        }
    }
    commit_scan(
        tx,
        coll,
        &existing,
        FreshSeen {
            fresh,
            seen,
            stat_failed,
        },
        opts,
        &mut rep,
        generation,
    )
    .await?;
    index_collection_s3(coll.id, db, store, bucket, prefix, opts, &mut rep).await;
    emit_progress(
        opts,
        ScanProgress {
            phase: ScanPhase::Done,
            done: total_candidates,
            total: total_candidates,
            current: None,
        },
    );
    Ok(rep)
}
