//! Scan, worker, search, calibre and stdin helpers.

use crate::backend::CliHandler;
use lgl_jobs::{JobKind, Worker, idempotency_key};
use lgl_scanner::{ScanOutcome, ScanPhase, ScanProgress, ScanReport, scan_progress_step};
use lgl_storage::{Db, JobRow, SearchHit};
use std::path::Path;
use std::sync::Arc;

/// Build the scan store for one collection (ADR-0004 D4/D6,
/// Slice 4): for local collections this is `None`; for s3
/// collections it resolves the AWS credential chain fail-closed
/// (exactly like the server startup check) and builds the client
/// from the shared [`lgl_s3::StoreConfig::from_env`] defaults +
/// the row's `CollectionOverrides` (the same construction the
/// server factory performs — one definition, no drift).
/// Unknown collections return `None` so `scan_collection` keeps
/// its existing not-found error path.
#[cfg(feature = "s3")]
pub(crate) async fn s3_store_for(
    db: &Db,
    collection: &str,
) -> anyhow::Result<Option<Arc<dyn lgl_s3::ObjectStore>>> {
    let Ok(coll) = db.get_collection_by_name(collection).await else {
        return Ok(None);
    };
    if coll.backend != "s3" {
        return Ok(None);
    }
    lgl_s3::resolve_credentials().await.map_err(|_| {
        anyhow::anyhow!(
            "s3 collections exist but the AWS credential chain does not resolve; \
             configure credentials (env / shared files / IMDS) and restart"
        )
    })?;
    let config = lgl_s3::StoreConfig::from_env();
    let overrides = lgl_s3::CollectionOverrides {
        region: coll.s3_region.clone(),
        endpoint_url: coll.s3_endpoint.clone(),
    };
    let store = lgl_s3::S3ObjectStore::from_config(&config, Some(&overrides)).await?;
    Ok(Some(Arc::new(store) as Arc<dyn lgl_s3::ObjectStore>))
}

pub(crate) async fn scan_inline(
    db: &Db,
    data_dir: &Path,
    collection: &str,
    deep: bool,
    force: bool,
) -> anyhow::Result<ScanReport> {
    if force {
        // Break a held lease before claiming (loud, mandatory when a
        // lock was actually held; silent when none was held to avoid
        // noise on normal runs). Unknown collections fall through to
        // `scan_collection` below for its existing error path — never
        // clear a non-existent row.
        if let Ok(coll) = db.get_collection_by_name(collection).await
            && let Some(pre) = db.get_scan_lock(coll.id).await?
            && pre.lock_held
        {
            db.clear_scan_lock(coll.id).await?;
            eprintln!(
                "warning: broke scan lock for {collection} (locked until {})",
                pre.locked_until.as_deref().unwrap_or("unknown")
            );
        }
    }
    let progress_collection = collection.to_string();
    #[allow(unused_mut)]
    let mut opts = lgl_scanner::ScanOptions {
        deep,
        cache_dir: data_dir.join("cache"),
        progress: Some(Arc::new(move |p: ScanProgress| {
            let step = scan_progress_step(p.total);
            if p.done == 0 || p.phase == ScanPhase::Done || p.done.is_multiple_of(step) {
                match &p.current {
                    Some(cur) => eprintln!(
                        "scan {progress_collection}: {}/{} {} {cur}",
                        p.done, p.total, p.phase
                    ),
                    None => eprintln!(
                        "scan {progress_collection}: {}/{} {}",
                        p.done, p.total, p.phase
                    ),
                }
            }
        })),
        ..Default::default()
    };
    // S3 scan store (feature only): fail-closed credential check
    // + factory-identical construction before scanning, so an
    // unreachable store can never become a silent mis-scan.
    #[cfg(feature = "s3")]
    if let Some(store) = s3_store_for(db, collection).await? {
        opts.s3_store = Some(store);
    }
    let rep = lgl_scanner::scan_collection(db, collection, &opts).await?;
    println!(
        "scan {collection}: {:?} gen={} added={} updated={} moved={} restored={} missing={}",
        rep.outcome, rep.generation, rep.added, rep.updated, rep.moved, rep.restored, rep.missing
    );
    for w in &rep.warnings {
        println!("warning: {w}");
    }
    if matches!(rep.outcome, ScanOutcome::Aborted | ScanOutcome::Failed) {
        anyhow::bail!("scan did not complete: {:?}", rep.outcome);
    }
    Ok(rep)
}

pub(crate) async fn scan_enqueue(
    db: &Db,
    data_dir: &Path,
    collection: &str,
    deep: bool,
) -> anyhow::Result<JobRow> {
    let _ = data_dir;
    let key = idempotency_key(JobKind::ScanCollection, collection);
    let payload = serde_json::json!({"collection": collection, "deep": deep}).to_string();
    // CLI jobs carry no initiator (NULL): admin-visible only.
    let job = db
        .enqueue_job("scan_collection", &key, &payload, 0, 3, 0, None)
        .await?;
    println!("enqueued job id={} key={}", job.id, job.idempotency_key);
    Ok(job)
}

pub(crate) async fn worker_run(
    db: &Db,
    data_dir: &Path,
    once: bool,
    until_idle: bool,
    kinds: Vec<String>,
    lease_secs: i64,
) -> anyhow::Result<usize> {
    let _ = until_idle;
    for k in &kinds {
        if k != "scan_collection" && k != "reindex" {
            anyhow::bail!("unsupported kind: {k}");
        }
    }
    let recovered = db.recover_crashed().await?;
    println!("recovered {recovered} stale jobs");
    let handler = CliHandler {
        db: db.clone(),
        data_dir: data_dir.to_path_buf(),
    };
    let worker = Worker::new(db.clone(), kinds, lease_secs, handler);
    if once {
        let did = worker.run_once().await?;
        Ok(if did { 1 } else { 0 })
    } else {
        let n = worker.run_until_idle().await?;
        Ok(n)
    }
}

pub(crate) async fn search_cmd(
    db: &Db,
    data_dir: &Path,
    query: &str,
    collections: &[String],
    limit: i64,
) -> anyhow::Result<Vec<SearchHit>> {
    let _ = data_dir;
    let ids: Vec<i64> = if collections.is_empty() {
        db.list_collections()
            .await?
            .into_iter()
            .map(|c| c.id)
            .collect()
    } else {
        let mut out = Vec::new();
        for name in collections {
            let c = db.get_collection_by_name(name).await?;
            out.push(c.id);
        }
        out
    };
    let hits = db.search_books(&ids, query, limit).await?;
    for h in &hits {
        println!("{} {}", h.book_id, h.title);
        println!("  {}", h.snippet);
    }
    Ok(hits)
}

pub(crate) async fn calibre_import(
    db: &Db,
    data_dir: &Path,
    collection: &str,
    calibre_db: &Path,
    dry_run: bool,
) -> anyhow::Result<lgl_calibre::CalibreReport> {
    let _ = data_dir;
    let coll = match db.get_collection_by_name(collection).await {
        Ok(c) => c,
        Err(_) => {
            if let Ok(id) = collection.parse::<i64>() {
                db.get_collection(id).await?
            } else {
                db.get_collection_by_name(collection).await?
            }
        }
    };
    let opts = lgl_calibre::CalibreImportOptions { dry_run };
    let rep = lgl_calibre::import_collection(db, coll.id, calibre_db, &opts).await?;
    println!(
        "calibre import {}: seen={} matched={} filled={} skipped={}",
        if dry_run { "(dry-run)" } else { "" },
        rep.books_seen,
        rep.books_matched,
        rep.fields_filled,
        rep.books_skipped
    );
    for w in &rep.warnings {
        println!("warning: {w}");
    }
    if dry_run {
        println!("dry-run: no changes written");
    }
    Ok(rep)
}

pub(crate) fn read_password_stdin() -> anyhow::Result<String> {
    use std::io::BufRead as _;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    if line.ends_with('\n') {
        line.pop();
        if line.ends_with('\r') {
            line.pop();
        }
    }
    Ok(line)
}

/// Backfill the full-text chunk index (Phase A): walk present EPUB files
/// and index them, skipping unchanged fingerprints. Idempotent and
/// resumable via `chunk_index_state`. MOBI/AZW3 are explicitly NOT
/// indexed (skipped silently, counted separately nowhere). With an
/// embedder, chunks are semantically embedded too (Phase B) and a changed
/// embedding identity re-embeds even when the fingerprint matches.
pub(crate) async fn index_cmd(
    db: &Db,
    collection: &Option<String>,
    embedder: Option<&dyn lgl_embed::EmbeddingProvider>,
) -> anyhow::Result<(usize, usize, usize)> {
    use lgl_formats::{ParseLimits, chunk_sections, extract_epub_text};
    let colls = match collection {
        Some(name) => vec![db.get_collection_by_name(name).await?],
        None => db.list_collections().await?,
    };
    let limits = ParseLimits::default();
    let identity = embedder.map(|e| e.embedding_identity());
    let (mut indexed, mut skipped, mut failed) = (0usize, 0usize, 0usize);
    for coll in &colls {
        // S3 collections have no local files to index (Slice 4's
        // scan owns any future bytes); skip them, never open a
        // NULL root.
        let Some(coll_root) = coll.root_path.as_deref() else {
            println!(
                "warning: s3 collection {} skipped (no local files)",
                coll.name
            );
            continue;
        };
        for row in db.list_files_by_collection(coll.id).await? {
            if row.format != "epub" || row.status != "present" {
                continue;
            }
            let state = db.chunk_state(row.id).await?;
            let fp_ok = state
                .as_ref()
                .and_then(|s| s.fingerprint.clone())
                .as_deref()
                == Some(row.fingerprint.as_str());
            let id_ok = match (
                &identity,
                state.as_ref().and_then(|s| s.embedding_identity.clone()),
            ) {
                (None, _) => true,
                (Some(want), Some(got)) => want == &got,
                (Some(_), None) => false,
            };
            if fp_ok && id_ok {
                skipped += 1;
                continue;
            }
            let path = Path::new(coll_root).join(&row.rel_path_raw);
            let mut f = match std::fs::File::open(&path) {
                Ok(f) => f,
                Err(e) => {
                    println!("warning: cannot open file {}: {e}", row.id);
                    failed += 1;
                    continue;
                }
            };
            let sections = match extract_epub_text(&mut f, &limits) {
                Ok(s) => s,
                Err(e) => {
                    println!("warning: cannot extract file {}: {e}", row.id);
                    failed += 1;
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
            // Embed before the (single) storage transaction; failures
            // warn (file id only) and fall back to text-only indexing,
            // exactly like the scanner hook.
            let embeddings: Option<Vec<Vec<f32>>> = match (embedder, chunks.is_empty()) {
                (Some(p), false) => {
                    let contents: Vec<String> = chunks.iter().map(|c| c.content.clone()).collect();
                    match p.embed_documents(&contents).await {
                        Ok(v) => Some(v),
                        Err(e) => {
                            println!(
                                "warning: embedding failed for file {}: {e} (text-only index kept)",
                                row.id
                            );
                            None
                        }
                    }
                }
                _ => None,
            };
            let (embeddings_ref, identity_ref) = match &embeddings {
                Some(v) => (Some(v.as_slice()), identity.as_deref()),
                None => (None, None),
            };
            db.index_file_chunks_with_vectors(
                row.id,
                &row.fingerprint,
                &chunks,
                embeddings_ref,
                identity_ref,
            )
            .await?;
            indexed += 1;
        }
    }
    println!("index: indexed={indexed} skipped={skipped} failed={failed}");
    Ok((indexed, skipped, failed))
}
