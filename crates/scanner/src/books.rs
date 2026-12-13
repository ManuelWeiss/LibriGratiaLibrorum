use crate::classify::{ParsedFile, file_basename, stem_of};
use crate::types::{ScanError, ScanOptions, ScanReport};
use lgl_formats::{RawMetadata, clean_text_field, sort_key};
use lgl_storage::Tx;
use std::path::Path;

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
    // Filename fallback reuses the single `clean_text_field` helper:
    // blank/whitespace-only/control-only stems become missing (""),
    // embedded controls are stripped, overlong stems truncated.
    // Never store a hostile stem as truthy title text.
    let title = best.metadata.title.clone().unwrap_or_else(|| {
        clean_text_field(
            stem_of(file_basename(&best.raw)),
            opts.parse_limits.max_field_len,
        )
        .unwrap_or_default()
    });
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
