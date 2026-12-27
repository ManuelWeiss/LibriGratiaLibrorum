use crate::classify::ParsedFile;
use crate::discover::discover;
use crate::fingerprint::fingerprint;
use crate::parse::{parse_new, refresh_changed};
use crate::scan_commit::commit_scan;
use crate::types::{
    ScanError, ScanOptions, ScanOutcome, ScanPhase, ScanProgress, ScanReport, cap_scan_warnings,
};
use lgl_collfs::{FsError, RelativePath, SecureCollectionFs, open_collection};
use lgl_storage::{BookFileRow, Db, StorageError};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub(crate) fn missing_root_warning(coll: &lgl_storage::CollectionRow, action: &str) -> String {
    // The scan report notes that nothing was marked missing; the watch
    // setup bail carries no such note. Both share the same backend
    // diagnosis so a `NULL` local root is never blamed on s3.
    let note = if action == "scanned" {
        "; nothing marked missing"
    } else {
        ""
    };
    if coll.backend == "s3" {
        format!("s3 collection cannot be {action} locally (backend s3){note}")
    } else {
        format!("collection {} has no root_path configured{note}", coll.name)
    }
}

pub async fn scan_collection(
    db: &Db,
    collection_name: &str,
    opts: &ScanOptions,
) -> Result<ScanReport, ScanError> {
    let coll = db.get_collection_by_name(collection_name).await?;
    // Dispatch on the collection backend. S3 has no local root:
    // with the `s3` feature + a configured store + bucket/prefix,
    // the S3 path runs; anything else stays fail-closed with the
    // same Aborted shape as a missing root (never marking
    // anything missing).
    if coll.backend == "s3" {
        #[cfg(feature = "s3")]
        {
            let (Some(bucket), Some(prefix)) =
                (coll.s3_bucket.as_deref(), coll.s3_prefix.as_deref())
            else {
                return Ok(ScanReport {
                    collection: coll.name,
                    outcome: ScanOutcome::Aborted,
                    generation: 0,
                    warnings: vec![
                        "s3 collection missing bucket/prefix; nothing marked missing".to_string(),
                    ],
                    ..Default::default()
                });
            };
            let Some(store) = opts.s3_store.as_deref() else {
                return Ok(ScanReport {
                    collection: coll.name,
                    outcome: ScanOutcome::Aborted,
                    generation: 0,
                    warnings: vec![
                        "s3 collection cannot be scanned without an object store; nothing marked missing"
                            .to_string(),
                    ],
                    ..Default::default()
                });
            };
            let generation = match db.claim_scan(coll.id).await {
                Err(StorageError::Conflict(msg)) => return Err(ScanError::LockHeld(msg)),
                r => r?,
            };
            let rep =
                crate::scan_s3::run_scan_s3(db, &coll, store, bucket, prefix, opts, generation)
                    .await;
            return match rep {
                Ok(mut rep) => {
                    if !(rep.outcome.may_mark_missing() || rep.warnings.is_empty()) {
                        rep.outcome = ScanOutcome::CompletedWithWarnings;
                    }
                    cap_scan_warnings(&mut rep);
                    db.release_scan(coll.id, rep.outcome.as_str()).await?;
                    Ok(rep)
                }
                Err(e) => {
                    db.release_scan(coll.id, ScanOutcome::Failed.as_str())
                        .await
                        .ok();
                    Err(e)
                }
            };
        }
        #[cfg(not(feature = "s3"))]
        {
            return Ok(ScanReport {
                collection: coll.name,
                outcome: ScanOutcome::Aborted,
                generation: 0,
                warnings: vec![
                    "s3 collection cannot be scanned locally (backend s3); nothing marked missing"
                        .to_string(),
                ],
                ..Default::default()
            });
        }
    }
    let Some(root_path) = coll.root_path.as_deref() else {
        let warning = missing_root_warning(&coll, "scanned");
        return Ok(ScanReport {
            collection: coll.name,
            outcome: ScanOutcome::Aborted,
            generation: 0,
            warnings: vec![warning],
            ..Default::default()
        });
    };
    let root = PathBuf::from(root_path);
    if !root.is_dir() {
        return Ok(ScanReport {
            collection: coll.name,
            outcome: ScanOutcome::Aborted,
            generation: 0,
            warnings: vec![format!(
                "collection root {} is missing or not a directory; nothing marked missing",
                root.display()
            )],
            ..Default::default()
        });
    }
    let fs =
        open_collection(&root, coll.follow_symlinks).map_err(|e| ScanError::Io(e.to_string()))?;
    let generation = match db.claim_scan(coll.id).await {
        Err(StorageError::Conflict(msg)) => return Err(ScanError::LockHeld(msg)),
        r => r?,
    };
    let rep = run_scan(db, &coll, &*fs, opts, generation).await;
    match rep {
        Ok(mut rep) => {
            if !(rep.outcome.may_mark_missing() || rep.warnings.is_empty()) {
                rep.outcome = ScanOutcome::CompletedWithWarnings;
            }
            cap_scan_warnings(&mut rep);
            db.release_scan(coll.id, rep.outcome.as_str()).await?;
            Ok(rep)
        }
        Err(e) => {
            db.release_scan(coll.id, ScanOutcome::Failed.as_str())
                .await
                .ok();
            Err(e)
        }
    }
}

pub(crate) struct ExistingMaps {
    pub(crate) by_raw: HashMap<String, BookFileRow>,
    pub(crate) by_norm: HashMap<String, i64>,
}

/// Invoke the progress callback if one is configured; `None` is a no-op
/// so the callback-less path is behaviourally identical to before.
pub(crate) fn emit_progress(opts: &ScanOptions, progress: ScanProgress) {
    if let Some(cb) = &opts.progress {
        cb(progress);
    }
}

/// Candidate-loop output handed to the commit phase: newly parsed files
/// plus the stored paths already accounted for in this scan. `stat_failed`
/// holds norms of per-file skips whose `stat` and rescue `open` both
/// failed (last resort); they exist on disk but this scan must never
/// mark them missing. Rescued files are normal candidates and never
/// appear here.
pub(crate) struct FreshSeen {
    pub(crate) fresh: Vec<ParsedFile>,
    pub(crate) seen: HashSet<String>,
    pub(crate) stat_failed: HashSet<String>,
}

pub(crate) async fn run_scan(
    db: &Db,
    coll: &lgl_storage::CollectionRow,
    fs: &dyn SecureCollectionFs,
    opts: &ScanOptions,
    generation: i64,
) -> Result<ScanReport, ScanError> {
    let mut rep = ScanReport {
        collection: coll.name.clone(),
        outcome: ScanOutcome::Completed,
        generation,
        ..Default::default()
    };
    // Unreachable via `scan_collection` (s3/no-root aborts there);
    // kept total so direct callers never panic on a NULL root_path.
    let Some(root_path) = coll.root_path.as_deref() else {
        return Ok(ScanReport {
            collection: coll.name.clone(),
            outcome: ScanOutcome::Aborted,
            generation,
            warnings: vec![missing_root_warning(coll, "scanned")],
            ..Default::default()
        });
    };
    let (candidates, walk_ok, stat_failed) =
        discover(Path::new(root_path), fs, &opts.ignore_patterns, &mut rep);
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
    // Reference-transfer markers: bytes transferred OUT of
    // this collection still sit under its root and must never
    // resurrect as a fresh book here. Suppression is by exact path +
    // full hash, checked after the candidate is parsed (the hash is
    // needed to tell "still the transferred bytes" from a different
    // file written to the same path since).
    let marks: std::collections::HashSet<(String, String)> = db
        .list_transferred_marks(coll.id)
        .await?
        .into_iter()
        .map(|m| (m.rel_path_raw, m.content_hash))
        .collect();

    // Every persist below lands in one transaction together with its
    // outbox events; a crash before commit leaves no partial state.
    let mut tx = db.transaction().await?;
    tx.outbox_emit(
        "scan.started",
        &format!(
            "{{\"collection_id\":{},\"generation\":{generation}}}",
            coll.id
        ),
    )
    .await?;

    // (raw, row) for files whose content changed or which reappeared.
    let mut seen: HashSet<String> = HashSet::new();
    // New files needing books, with parsed metadata.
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
        // Collision against a *different* stored path with the same norm.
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
                // New file: fingerprint first.
                let mut opened = match fs.open_read(&RelativePath {
                    raw: cand.raw.clone(),
                    norm: cand.norm.clone(),
                }) {
                    Ok(o) => o,
                    Err(FsError::NotFound) => continue,
                    Err(e) => {
                        rep.warnings.push(format!("cannot open {}: {e}", cand.raw));
                        rep.outcome = ScanOutcome::CompletedWithWarnings;
                        continue;
                    }
                };
                let fp = match fingerprint(&mut opened, cand.size) {
                    Ok(f) => f,
                    Err(e) => {
                        rep.warnings
                            .push(format!("cannot fingerprint {}: {e}", cand.raw));
                        rep.outcome = ScanOutcome::CompletedWithWarnings;
                        continue;
                    }
                };
                match parse_new(fs, cand, &fp, opts, &mut rep).await? {
                    Some(p) => {
                        // Transferred away from this collection, still
                        // on disk: never re-add it here (the row now
                        // fronts these bytes under the destination).
                        // Different bytes at the same path fall through
                        // and scan as a new file, as usual.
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
                    // Reappeared: treat as changed.
                    refresh_changed(&mut tx, fs, row, cand, opts, &mut rep, true).await?;
                } else if opts.deep
                    || row.size != cand.size as i64
                    || row.mtime_ns != cand.mtime_ns as i64
                {
                    refresh_changed(&mut tx, fs, row, cand, opts, &mut rep, false).await?;
                } else {
                    tx.touch_file(row.id).await?;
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
    // Full-text hook: synchronous AFTER the scan commit transaction
    // (the scanner context has no background executor; indexing
    // inside the commit tx would bloat it and roll back the scan
    // on an index failure). Only EPUB is indexed; MOBI/AZW3 are
    // explicitly NOT indexed (no error, no stub). Failures warn
    // with the file id only (never book text) and never fail the
    // scan.
    index_collection(coll.id, db, fs, opts, &mut rep).await;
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

/// Index present EPUB files whose stored fingerprint differs from
/// `chunk_index_state` (or whose embedding identity differs from the
/// configured provider's). Failures warn (file id only) and are swallowed.
async fn index_collection(
    collection_id: i64,
    db: &Db,
    fs: &dyn SecureCollectionFs,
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
        let rel = RelativePath {
            raw: row.rel_path_raw.clone(),
            norm: row.rel_path_norm.clone(),
        };
        let mut opened = match fs.open_read(&rel) {
            Ok(o) => o,
            Err(e) => {
                rep.warnings
                    .push(format!("full-text index failed for file {}: {e}", row.id));
                continue;
            }
        };
        let sections = match extract_epub_text(&mut opened, &opts.parse_limits) {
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
        // Embed BEFORE the storage transaction (chunks + vectors land in
        // one tx inside index_file_chunks_with_vectors). Inference or
        // model-not-downloaded failures warn and fall back to text-only
        // indexing (vectors absent, NULL identity, retried next scan).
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
        // On embedding failure the identity must land as NULL (not the
        // configured one) so the next scan retries the vectors instead
        // of treating this text-only pass as complete.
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
