use crate::books::{create_book_with_files, file_payload};
use crate::classify::{ParsedFile, norm_path, split_parent_stem, stem_of};
use crate::scan::{ExistingMaps, FreshSeen};
use crate::types::{ScanError, ScanOptions, ScanReport};
use lgl_storage::{BookFileRow, Tx};
use std::collections::{HashMap, HashSet};

pub(crate) async fn commit_scan(
    mut tx: Tx<'_>,
    coll: &lgl_storage::CollectionRow,
    existing: &ExistingMaps,
    progress: FreshSeen,
    opts: &ScanOptions,
    rep: &mut ScanReport,
    generation: i64,
) -> Result<(), ScanError> {
    let FreshSeen {
        fresh,
        mut seen,
        stat_failed,
    } = progress;
    // Move detection: vanished present files vs fresh files by fingerprint.
    // Per-file stat+open failures are excluded here too: the file still
    // exists on disk, so it is never a vanished move candidate.
    let vanished: Vec<BookFileRow> = existing
        .by_raw
        .values()
        .filter(|r| r.status == "present" && !seen.contains(&r.rel_path_raw))
        .filter(|r| !stat_failed.contains(&r.rel_path_norm))
        .cloned()
        .collect();
    let mut vanished_by_fp: HashMap<String, Vec<BookFileRow>> = HashMap::new();
    for row in vanished {
        vanished_by_fp
            .entry(row.fingerprint.clone())
            .or_default()
            .push(row);
    }
    let mut still_fresh = Vec::new();
    let mut moved_ids: HashSet<i64> = HashSet::new();
    for p in fresh {
        // A vanished row is a move candidate only on a full-hash
        // match (plan section 9.2: "Move detection requires
        // full-hash confirmation"). The fingerprint alone
        // (size + head/tail) is craftable adversarially (same size
        // and head/tail, different middle) and must never steal a
        // book's identity. `parse_new` already hashed the new
        // bytes, so confirmation is a pure comparison with no
        // extra I/O. Rows without a stored hash (legacy) therefore
        // never move: they are honestly `missing` + `added`.
        let mut moved = false;
        if let Some(cands) = vanished_by_fp.get_mut(&p.fingerprint)
            && let Some(pos) = cands.iter().position(|v| {
                v.content_hash
                    .as_ref()
                    .is_some_and(|h| h == &p.content_hash)
            })
        {
            let v = cands.remove(pos);
            tx.update_file_paths(v.id, &p.raw, &p.norm).await?;
            tx.refresh_file(v.id, p.size as i64, p.mtime_ns, &p.fingerprint)
                .await?;
            tx.set_file_hash(v.id, &p.content_hash).await?;
            tx.outbox_emit(
                "file.moved",
                &format!(
                    "{{\"file_id\":{},\"book_id\":{},\"from\":{:?},\"to\":{:?}}}",
                    v.id, v.book_id, v.rel_path_raw, p.raw
                ),
            )
            .await?;
            rep.moved += 1;
            moved_ids.insert(v.id);
            seen.insert(p.raw.clone());
            moved = true;
        }
        if !moved {
            still_fresh.push(p);
        }
    }

    // Group truly-new files. Exact-hash duplicates (same scan batch or
    // already stored) join the existing book; sibling files (same dir +
    // stem) share one new book.
    let mut batch_books: HashMap<String, i64> = HashMap::new();
    let mut groups: HashMap<(String, String), Vec<ParsedFile>> = HashMap::new();
    for p in still_fresh {
        if let Some(&bid) = batch_books.get(&p.content_hash) {
            let row = tx
                .insert_file(
                    bid,
                    coll.id,
                    &p.raw,
                    &p.norm,
                    p.format.as_str(),
                    p.size as i64,
                    p.mtime_ns,
                    &p.fingerprint,
                    Some(&p.content_hash),
                )
                .await?;
            rep.added += 1;
            tx.outbox_emit("file.added", &file_payload(row.id, bid))
                .await?;
            continue;
        }
        if let Some(d) = tx
            .find_present_by_hash(coll.id, &p.content_hash)
            .await?
            .first()
        {
            let bid = d.book_id;
            let row = tx
                .insert_file(
                    bid,
                    coll.id,
                    &p.raw,
                    &p.norm,
                    p.format.as_str(),
                    p.size as i64,
                    p.mtime_ns,
                    &p.fingerprint,
                    Some(&p.content_hash),
                )
                .await?;
            batch_books.insert(p.content_hash.clone(), bid);
            rep.added += 1;
            tx.outbox_emit("file.added", &file_payload(row.id, bid))
                .await?;
            continue;
        }
        let (parent, file) = split_parent_stem(&p.raw);
        let key = (
            norm_path(&parent).to_lowercase(),
            norm_path(stem_of(&file)).to_lowercase(),
        );
        groups.entry(key).or_default().push(p);
    }
    for files in groups.into_values() {
        // Prefer EPUB metadata, then MOBI, then AZW3.
        let mut files = files;
        files.sort_by_key(|f| match f.format {
            lgl_core::FileFormat::Epub => 0,
            lgl_core::FileFormat::Mobi => 1,
            lgl_core::FileFormat::Azw3 => 2,
        });
        // Recheck: an identical file may have been committed earlier in this
        // same scan (different sibling group, same bytes).
        let mut new_files = Vec::new();
        for f in files {
            if let Some(&bid) = batch_books.get(&f.content_hash) {
                let row = tx
                    .insert_file(
                        bid,
                        coll.id,
                        &f.raw,
                        &f.norm,
                        f.format.as_str(),
                        f.size as i64,
                        f.mtime_ns,
                        &f.fingerprint,
                        Some(&f.content_hash),
                    )
                    .await?;
                rep.added += 1;
                tx.outbox_emit("file.added", &file_payload(row.id, bid))
                    .await?;
            } else if let Some(d) = tx
                .find_present_by_hash(coll.id, &f.content_hash)
                .await?
                .first()
            {
                let bid = d.book_id;
                let row = tx
                    .insert_file(
                        bid,
                        coll.id,
                        &f.raw,
                        &f.norm,
                        f.format.as_str(),
                        f.size as i64,
                        f.mtime_ns,
                        &f.fingerprint,
                        Some(&f.content_hash),
                    )
                    .await?;
                batch_books.insert(f.content_hash.clone(), bid);
                rep.added += 1;
                tx.outbox_emit("file.added", &file_payload(row.id, bid))
                    .await?;
            } else {
                new_files.push(f);
            }
        }
        if new_files.is_empty() {
            continue;
        }
        let book_id = create_book_with_files(&mut tx, coll.id, &new_files, opts, &mut *rep).await?;
        for f in &new_files {
            batch_books.insert(f.content_hash.clone(), book_id);
        }
    }

    // Missing: only on a fully clean scan. Per-file stat+open failures
    // (last-resort skips) are excluded: they exist on disk, so this scan
    // never marks them missing, while genuinely deleted files still are.
    if rep.outcome.may_mark_missing() {
        let missing_ids: Vec<i64> = existing
            .by_raw
            .values()
            .filter(|r| r.status == "present" && !seen.contains(&r.rel_path_raw))
            .filter(|r| !stat_failed.contains(&r.rel_path_norm))
            .filter(|r| !moved_ids.contains(&r.id))
            .map(|r| r.id)
            .collect();
        rep.missing = tx.mark_missing(&missing_ids).await? as usize;
        for id in &missing_ids {
            let book_id = existing
                .by_raw
                .values()
                .find(|r| r.id == *id)
                .map(|r| r.book_id)
                .unwrap_or(0);
            tx.outbox_emit("file.missing", &file_payload(*id, book_id))
                .await?;
        }
    }

    tx.outbox_emit(
        "scan.finished",
        &format!(
            "{{\"collection_id\":{},\"generation\":{},\"outcome\":{:?},\"added\":{},\"updated\":{},\"moved\":{},\"missing\":{},\"restored\":{}}}",
            coll.id, generation, rep.outcome.as_str(), rep.added, rep.updated, rep.moved, rep.missing, rep.restored
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}
