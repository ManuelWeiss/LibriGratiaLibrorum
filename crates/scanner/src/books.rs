use crate::classify::{ParsedFile, file_basename, stem_of};
use crate::types::{ScanError, ScanOptions, ScanReport};
use lgl_formats::{RawMetadata, clean_text_field, is_garbage_field, sort_key};
use lgl_storage::Tx;
use std::path::Path;

/// Filename-derived title fallback: stem with `_`/`-` separators
/// rendered as spaces, then the single `clean_text_field` rule
/// (blank/whitespace/control-only stems become missing, embedded
/// controls stripped, overlong stems truncated).
pub(crate) fn filename_title(raw: &str, max_field_len: usize) -> String {
    let stem = stem_of(file_basename(raw));
    let spaced: String = stem
        .chars()
        .map(|c| if c == '_' || c == '-' { ' ' } else { c })
        .collect();
    let collapsed = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    clean_text_field(&collapsed, max_field_len).unwrap_or_default()
}

/// Book title for storage: extracted metadata wins unless it is
/// missing or binary-decode soup (see `is_garbage_field`); soup falls
/// back to the filename so an import never stores replacement-char
/// soup as a title.
pub(crate) fn book_title(md_title: &Option<String>, raw: &str, max_field_len: usize) -> String {
    match md_title {
        Some(t) if !is_garbage_field(t) => t.clone(),
        _ => filename_title(raw, max_field_len),
    }
}

/// Minimal event payload: globally unique file id plus its book.
/// Subscribers resolve collections through the file row.
pub(crate) fn file_payload(file_id: i64, book_id: i64) -> String {
    format!("{{\"file_id\":{file_id},\"book_id\":{book_id}}}")
}

pub(crate) async fn link_metadata(
    tx: &mut Tx<'_>,
    book_id: i64,
    md: &RawMetadata,
) -> Result<(), ScanError> {
    for (pos, creator) in md.creators.iter().enumerate() {
        if creator.trim().is_empty() {
            continue;
        }
        // Binary-decode soup authors are dropped, never stored.
        if is_garbage_field(creator) {
            continue;
        }
        let aid = tx.ensure_author(creator.trim()).await?;
        tx.link_author(book_id, aid, pos as i64).await?;
    }
    for (scheme, value) in &md.identifiers {
        if !value.trim().is_empty() {
            tx.insert_identifier(book_id, scheme.trim(), value.trim())
                .await?;
        }
    }
    for tag in &md.subjects {
        if tag.trim().is_empty() {
            continue;
        }
        let tid = tx.ensure_tag(tag.trim()).await?;
        tx.link_tag(book_id, tid).await?;
    }
    Ok(())
}

pub(crate) async fn store_cover(
    tx: &mut Tx<'_>,
    cache_dir: &Path,
    book_id: i64,
    file_id: i64,
    cover: &lgl_formats::Cover,
    rep: &mut ScanReport,
) -> Result<(), ScanError> {
    let hex = blake3::hash(&cover.bytes).to_hex().to_string();
    let name = format!("{hex}.png");
    if let Err(e) = std::fs::create_dir_all(cache_dir) {
        rep.warnings.push(format!("cover cache unavailable: {e}"));
        return Ok(());
    }
    let path = cache_dir.join(&name);
    if let Err(e) = std::fs::write(&path, &cover.bytes) {
        rep.warnings.push(format!("cover write failed: {e}"));
        return Ok(());
    }
    tx.upsert_asset(book_id, "cover", "orig", &name, Some(file_id))
        .await?;
    Ok(())
}

pub(crate) async fn create_book_with_files(
    tx: &mut Tx<'_>,
    collection_id: i64,
    files: &[ParsedFile],
    opts: &ScanOptions,
    rep: &mut ScanReport,
) -> Result<i64, ScanError> {
    let best = &files[0];
    // Filename fallback (missing or soup title) is shared with
    // `refresh_changed` via `book_title`.
    let title = book_title(
        &best.metadata.title,
        &best.raw,
        opts.parse_limits.max_field_len,
    );
    let book = tx
        .insert_book(
            &title,
            &sort_key(&title),
            best.metadata.series.as_deref(),
            best.metadata.series_index,
            best.metadata.publisher.as_deref(),
            best.metadata.language.as_deref(),
            best.metadata.description.as_deref(),
        )
        .await?;
    link_metadata(&mut *tx, book.id, &best.metadata).await?;
    tx.outbox_emit("book.created", &format!("{{\"book_id\":{}}}", book.id))
        .await?;
    for f in files {
        let row = tx
            .insert_file(
                book.id,
                collection_id,
                &f.raw,
                &f.norm,
                f.format.as_str(),
                f.size as i64,
                f.mtime_ns,
                &f.fingerprint,
                Some(&f.content_hash),
            )
            .await?;
        tx.outbox_emit("file.added", &file_payload(row.id, book.id))
            .await?;
        if let Some(cover) = &f.cover {
            let _ = store_cover(&mut *tx, &opts.cache_dir, book.id, row.id, cover, rep).await;
        }
        link_metadata(&mut *tx, book.id, &f.metadata).await?;
        rep.added += 1;
    }
    Ok(book.id)
}
