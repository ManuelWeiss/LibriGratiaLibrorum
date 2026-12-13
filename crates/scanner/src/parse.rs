use crate::books::{file_payload, link_metadata, store_cover};
use crate::classify::{Candidate, ParsedFile, detect_format, file_basename, handler_for, stem_of};
use crate::fingerprint::{fingerprint, full_hash};
use crate::types::{ScanError, ScanOptions, ScanOutcome, ScanReport};
use lgl_collfs::{FsError, RelativePath, SecureCollectionFs};
use lgl_formats::{FormatError, RawMetadata, clean_text_field, sort_key};
use lgl_storage::{BookFileRow, Tx};

/// Parse a brand-new file. Returns None when the file must be retried later
/// (parse failure). DRM files get a stub entry so they are not retried.
pub(crate) async fn parse_new(
    fs: &dyn SecureCollectionFs,
    cand: &Candidate,
    fp: &str,
    opts: &ScanOptions,
    rep: &mut ScanReport,
) -> Result<Option<ParsedFile>, ScanError> {
    let mut opened = match fs.open_read(&RelativePath {
        raw: cand.raw.clone(),
        norm: cand.norm.clone(),
    }) {
        Ok(o) => o,
        Err(FsError::NotFound) => return Ok(None),
        Err(e) => {
            rep.warnings.push(format!("cannot open {}: {e}", cand.raw));
            return Ok(None);
        }
    };
    let format = match detect_format(&mut opened, &cand.raw, &opts.parse_limits) {
        Some(f) => f,
        None => {
            rep.warnings
                .push(format!("unrecognized file format: {}", cand.raw));
            return Ok(None);
        }
    };
    let handler = handler_for(format, &opts.parse_limits);
    let parsed = match handler.extract_metadata(&mut opened) {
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
    let cover = match handler.extract_cover(&mut opened) {
        Ok(c) => c,
        Err(e) => {
            rep.warnings
                .push(format!("cover failed for {}: {e}", cand.raw));
            None
        }
    };
    // Fresh handle for hashing (parse consumed the stream position).
    // Per-file I/O failures are warnings (retry next scan), never a
    // whole-scan abort: a file deleted/truncated mid-scan must not
    // turn the scan `Failed` and block all other files.
    let mut opened = match fs.open_read(&RelativePath {
        raw: cand.raw.clone(),
        norm: cand.norm.clone(),
    }) {
        Ok(o) => o,
        Err(FsError::NotFound) => return Ok(None),
        Err(e) => {
            rep.warnings.push(format!("cannot open {}: {e}", cand.raw));
            return Ok(None);
        }
    };
    let hash = match full_hash(&mut opened) {
        Ok(h) => h,
        Err(e) => {
            rep.warnings.push(format!("cannot hash {}: {e}", cand.raw));
            return Ok(None);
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

/// Re-parse a changed or reappeared file and update its book.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn refresh_changed(
    tx: &mut Tx<'_>,
    fs: &dyn SecureCollectionFs,
    row: &BookFileRow,
    cand: &Candidate,
    opts: &ScanOptions,
    rep: &mut ScanReport,
    restored: bool,
) -> Result<(), ScanError> {
    let mut opened = match fs.open_read(&RelativePath {
        raw: cand.raw.clone(),
        norm: cand.norm.clone(),
    }) {
        Ok(o) => o,
        Err(FsError::NotFound) => return Ok(()),
        Err(e) => {
            rep.warnings.push(format!("cannot open {}: {e}", cand.raw));
            rep.outcome = ScanOutcome::CompletedWithWarnings;
            return Ok(());
        }
    };
    let format = match detect_format(&mut opened, &cand.raw, &opts.parse_limits) {
        Some(f) => f,
        None => {
            rep.warnings
                .push(format!("unrecognized file format: {}", cand.raw));
            return Ok(());
        }
    };
    let handler = handler_for(format, &opts.parse_limits);
    let fp = match fingerprint(&mut opened, cand.size) {
        Ok(f) => f,
        Err(e) => {
            rep.warnings
                .push(format!("cannot fingerprint {}: {e}", cand.raw));
            return Ok(());
        }
    };
    let parsed = match handler.extract_metadata(&mut opened) {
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
    // Hash the fresh bytes for future move/duplicate confirmation.
    let mut opened = match fs.open_read(&RelativePath {
        raw: cand.raw.clone(),
        norm: cand.norm.clone(),
    }) {
        Ok(o) => o,
        Err(FsError::NotFound) => return Ok(()),
        Err(e) => {
            rep.warnings.push(format!("cannot open {}: {e}", cand.raw));
            return Ok(());
        }
    };
    let hash = match full_hash(&mut opened) {
        Ok(h) => h,
        Err(e) => {
            rep.warnings.push(format!("cannot hash {}: {e}", cand.raw));
            return Ok(());
        }
    };
    let book = tx.get_book(row.book_id).await?;
    // Filename fallback reuses the single `clean_text_field` helper
    // (see `create_book_with_files`).
    let title = parsed.title.clone().unwrap_or_else(|| {
        clean_text_field(
            stem_of(file_basename(&cand.raw)),
            opts.parse_limits.max_field_len,
        )
        .unwrap_or_default()
    });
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
    if let Ok(Some(cover)) = handler.extract_cover(&mut opened) {
        let _ = store_cover(&mut *tx, &opts.cache_dir, book.id, row.id, &cover, rep).await;
    }
    Ok(())
}
