//! Physical move + copy (plan §2.2): the two file-I/O modes of
//! `POST /api/v1/books/move`, sharing the transfer's envelope (one
//! `move_files` job per request, all-or-nothing validation up
//! front, verify-then-commit job, initiator re-checked at
//! execution).
//!
//! Layout: plan §2.2 does not specify the destination path layout.
//! The choice here is **same relative path** — the file lands at its
//! source-relative path under the destination root. That keeps the
//! directory organization, makes collisions explicit (never
//! merged/overwritten silently), and keeps the row math identical
//! to the scanner's view of the destination (a later destination
//! scan finds the bytes exactly at the recorded path).
//!
//! Placement rules (plan §2.2 + §7):
//!
//! - `physical`: managed → managed only (a readonly source is never
//!   written to; a readonly destination cannot hold a copy we
//!   could not delete back). Write on both collections required.
//! - `copy`: into a managed destination; the source may be readonly
//!   (only its bytes are read, never modified).
//!
//! Anything else is the generic 422 `not_editable`.
//!
//! Hash discipline: the scanner's own functions are reused, never
//! re-implemented (`lgl_scanner::full_hash` for the source hash and
//! the destination re-hash after the copy, `lgl_scanner::fingerprint`
//! for the copied row). Staging order per file:
//!
//! 1. stat source (regular + stored size)
//! 2. hash source (must match the stored hash when one exists; a
//!    mismatch is a permanent stop, never a silent re-homing of
//!    changed bytes)
//! 3. no-clobber copy into the destination (temp file + fsync +
//!    atomic rename inside `write_stream`)
//! 4. re-open + re-hash the destination copy (must equal the source
//!    hash).
//!
//! Only when every file is hash-verified does the single DB
//! transaction commit.
//!
//! Hash-verify + delete-ordering rule: **the source bytes are
//! deleted ONLY after the destination copy has been hash-verified
//! AND the database transaction has committed. Until that point
//! the source is authoritative; a failure anywhere before the
//! commit removes the destination copies this run wrote and leaves
//! the book + bytes in the source. After the commit a failed source
//! delete is survivable: the moved row carries the
//! `transferred_from` marker (the transfer mechanism), so the
//! source scan still suppresses the undeleted bytes.
//!
//! Resurrection (physical): the source row no longer exists (the
//! same row id was re-homed), so the source scan has no row to
//! mark missing and nothing to re-add; the deleted bytes are simply
//! absent from the source walk (`scan.rs`: candidates come from
//! `discover` over the root; only `Completed` scans may mark
//! missing, §9.1). The marker entry (`scan.rs` `marks` check) covers
//! the delete-failure/crash window where bytes remain.
//! Resurrection (copy): source row untouched (same collection +
//! path), so the source scan hits `existing.by_raw` and touches /
//! refreshes the same book — no fresh candidate, no duplicate; the
//! destination scan likewise finds the inserted row at the path.
//!
//! Idempotency: a staged destination file already holding the same
//! verified hash is kept as-is (no rewrite), so a job retry after a
//! crash between copy and commit converges instead of colliding
//! with its own staged bytes.

use lgl_collfs::{FsError, RelativePath};
use lgl_storage::{BookFileRow, CollectionRow, Db, FileCopy, FileJoin, FileMove};

use crate::state::WriteFactory;
use crate::transfer::{
    LoadedBook, TransferReject, alias_holds_bytes, dest_alias, hash_target_book,
};

/// The plan both entries (request and job) share: re-homed rows
/// (`physical`), collapsed rows (`physical` onto an existing
/// destination alias), inserted rows (`copy`). Hash-twin target
/// resolution mirrors transfer's [`hash_target_book`].
#[derive(Debug, Default)]
pub(crate) struct CopyMovePlan {
    pub moves: Vec<FileMove>,
    pub joins: Vec<FileJoin>,
    pub copies: Vec<FileCopy>,
}

/// Mode helpers: `physical` needs both sides managed; `copy` only
/// needs a managed destination (it reads, never writes, the source).
fn mode_allowed(mode: &str, src: &CollectionRow, dest: &CollectionRow) -> bool {
    match mode {
        "physical" => src.mode == "managed" && dest.mode == "managed",
        "copy" => dest.mode == "managed",
        _ => false,
    }
}

/// Stat + fully hash one source file (the request-time all-or-nothing
/// gate and the job's stage gate). Returns the verified hash. A
/// source that is gone, not regular, or changed since scan is a
/// refusal; genuine host I/O problems stay distinct so HTTP can 500
/// them (mirror the transfer verifier's `VerifyError` split).
/// S3 sources are verified through the object store (`stat` +
/// whole-object hash, the exact scan/scan_commit checks), never
/// through a NULL root.
async fn verify_source(
    src: &CollectionRow,
    file: &BookFileRow,
    factory: &WriteFactory,
) -> Result<String, TransferReject> {
    #[cfg(not(feature = "s3"))]
    let _ = factory;
    // S3 source: stat + whole-object hash via the store (Slice 5).
    if src.root_path.is_none() {
        #[cfg(feature = "s3")]
        {
            if let (Some(bucket), Some(prefix)) =
                (src.s3_bucket.as_deref(), src.s3_prefix.as_deref())
            {
                let write = factory
                    .store_for_write(src.s3_region.as_deref(), src.s3_endpoint.as_deref())
                    .await
                    .map_err(|e| TransferReject::Io(e.to_string()))?;
                let key = lgl_s3::object_key(prefix, &file.rel_path_norm);
                return crate::s3_write::verify_s3_bytes(
                    &*write.store,
                    bucket,
                    &key,
                    file.content_hash.as_deref(),
                    file.size,
                )
                .await
                .map(|v| v.hash)
                .map_err(|f| match f {
                    crate::s3_write::VerifyFail::NotThere => TransferReject::NotMovable(
                        "source file is not verifiably present".to_string(),
                    ),
                    crate::s3_write::VerifyFail::Changed => {
                        TransferReject::NotMovable("source file changed since scan".to_string())
                    }
                    crate::s3_write::VerifyFail::Io(m) => TransferReject::Io(m),
                });
            }
        }
        return Err(TransferReject::NotMovable(
            "source is not a local collection".to_string(),
        ));
    }
    let src_root = src.root_path.as_deref().unwrap();
    let fs = lgl_collfs::open_collection(std::path::Path::new(src_root), src.follow_symlinks)
        .map_err(|e| TransferReject::Io(e.to_string()))?;
    let rel = RelativePath::new(file.rel_path_raw.clone(), file.rel_path_norm.clone());
    let meta = fs.stat(&rel).map_err(|e| match e {
        FsError::Io(msg) => TransferReject::Io(msg),
        _ => TransferReject::NotMovable("source file is not verifiably present".to_string()),
    })?;
    if !meta.is_regular_file || meta.len as i64 != file.size {
        return Err(TransferReject::NotMovable(
            "source file changed since scan".to_string(),
        ));
    }
    let mut opened = fs.open_read(&rel).map_err(|_| {
        TransferReject::NotMovable("source file is not verifiably present".to_string())
    })?;
    let computed =
        lgl_scanner::full_hash(&mut opened).map_err(|e| TransferReject::Io(e.to_string()))?;
    if let Some(stored) = &file.content_hash
        && stored != &computed
    {
        return Err(TransferReject::NotMovable(
            "source file changed since scan".to_string(),
        ));
    }
    Ok(computed)
}

/// Push one physical collapse-into-survivor join (the source row
/// is deleted in the commit; its bytes are removed after).
fn push_join(
    plan: &mut CopyMovePlan,
    file: &BookFileRow,
    survivor_file_id: i64,
    source_hash: String,
) {
    plan.joins.push(FileJoin {
        file_id: file.id,
        survivor_file_id,
        entry_collection_id: file.collection_id,
        entry_raw: file.rel_path_raw.clone(),
        entry_norm: file.rel_path_norm.clone(),
        entry_hash: source_hash,
    });
}

/// Resolve every listed book into a physical/copy plan. Mirrors
/// [`crate::transfer::plan_transfer`]: batch-mate destination paths
/// claimed by an earlier planned file join it (physical) or are
/// covered by it (copy), pre-existing destination rows collapse
/// (physical) or are already present (copy) on exact-hash match,
/// and fresh paths join an existing destination book on exact
/// content-hash match (transfer's [`hash_target_book`]) or stay on
/// the source book. Missing files never move (split precedent);
/// files already in the destination stay put.
pub(crate) async fn plan_copy_move(
    db: &Db,
    dest: &CollectionRow,
    mode: &str,
    books: &[LoadedBook],
    factory: &WriteFactory,
) -> Result<CopyMovePlan, TransferReject> {
    let physical = mode == "physical";
    if dest.mode != "managed" {
        return Err(TransferReject::NotMovable(
            "destination is not managed".to_string(),
        ));
    }
    let mut plan = CopyMovePlan::default();
    // Destination rel paths already claimed by an earlier planned
    // staged file: (file_id, verified_hash). Identical bytes from a
    // second source row alias onto the same path: physical joins
    // the first row (mirror transfer); copy adds no second row (the
    // first row already fronts the identical bytes).
    let mut planned: std::collections::HashMap<String, (i64, String)> = Default::default();
    for loaded in books {
        let book_id = loaded.book.id;
        for file in loaded.files.iter().filter(|f| f.status == "present") {
            if file.collection_id == dest.id {
                continue;
            }
            let src = db.get_collection(file.collection_id).await?;
            if !mode_allowed(mode, &src, dest) {
                return Err(TransferReject::NotMovable(
                    "mode requires managed collections".to_string(),
                ));
            }
            let source_hash = verify_source(&src, file, factory).await?;
            let dest_raw = file.rel_path_raw.clone();
            let dest_norm = file.rel_path_norm.clone();
            if let Some((first_file, first_hash)) = planned.get(&dest_raw) {
                if *first_hash != source_hash {
                    return Err(TransferReject::NotMovable(
                        "destination path is shared by different bytes".to_string(),
                    ));
                }
                if physical {
                    push_join(&mut plan, file, *first_file, source_hash);
                }
                continue;
            }
            if let Some(alias) = dest_alias(db, dest.id, &dest_raw, &dest_norm).await? {
                if alias.status != "present" {
                    return Err(TransferReject::NotMovable(
                        "destination path has a stale row".to_string(),
                    ));
                }
                if !alias_holds_bytes(&alias, &source_hash) {
                    return Err(TransferReject::NotMovable(
                        "destination path holds different bytes".to_string(),
                    ));
                }
                // Bytes already fronted at the destination: physical
                // collapses the source row into the alias (mirror
                // transfer); copy needs no new row. The source bytes
                // of a physical join are still removed after commit.
                if physical {
                    push_join(&mut plan, file, alias.id, source_hash);
                }
                continue;
            }
            let target = hash_target_book(db, dest.id, &source_hash, book_id).await?;
            planned.insert(dest_raw.clone(), (file.id, source_hash.clone()));
            if physical {
                plan.moves.push(FileMove {
                    file_id: file.id,
                    from_book_id: book_id,
                    from_collection_id: file.collection_id,
                    from_raw: file.rel_path_raw.clone(),
                    from_norm: file.rel_path_norm.clone(),
                    dest_book_id: target,
                    dest_collection_id: dest.id,
                    dest_raw,
                    dest_norm,
                    verified_hash: source_hash.clone(),
                    entry_collection_id: file.collection_id,
                    entry_raw: file.rel_path_raw.clone(),
                    entry_norm: file.rel_path_norm.clone(),
                    entry_hash: source_hash,
                });
            } else {
                // `size`/`mtime_ns`/`fingerprint` are filled by the
                // job from the destination stat after the copy lands;
                // the plan itself is stat-free (it is re-resolved by
                // the job anyway).
                plan.copies.push(FileCopy {
                    file_id: file.id,
                    from_book_id: book_id,
                    from_collection_id: file.collection_id,
                    from_raw: file.rel_path_raw.clone(),
                    from_norm: file.rel_path_norm.clone(),
                    dest_book_id: target,
                    dest_collection_id: dest.id,
                    dest_raw,
                    dest_norm,
                    format: file.format.clone(),
                    size: 0,
                    mtime_ns: 0,
                    fingerprint: String::new(),
                    content_hash: source_hash,
                });
            }
        }
    }
    Ok(plan)
}

/// One staged file: identity for post-commit source deletes and
/// pre-commit cleanup of destination copies this run wrote.
struct Staged {
    dest_raw: String,
    dest_norm: String,
    src_collection_id: i64,
    src_raw: String,
    src_norm: String,
    /// True only when this run created the destination file (a
    /// pre-existing identical copy is never cleaned up).
    wrote: bool,
}

/// Copy one file's bytes source → dest and verify them, returning
/// the destination stat (`size`, `mtime_ns`) plus the scanner's own
/// fingerprint of the dest bytes. A destination file already
/// holding the same verified hash is kept (idempotent retry);
/// different bytes at the path are a refusal, never an overwrite.
fn stage_file(
    src: &dyn lgl_collfs::SecureCollectionFs,
    dst: &dyn lgl_collfs::SecureCollectionFs,
    file: &BookFileRow,
    dest_raw: &str,
    dest_norm: &str,
) -> Result<(i64, i64, String, bool), String> {
    let src_rel = RelativePath::new(file.rel_path_raw.clone(), file.rel_path_norm.clone());
    let dst_rel = RelativePath::new(dest_raw.to_string(), dest_norm.to_string());
    let meta = src
        .stat(&src_rel)
        .map_err(|e| format!("source stat failed: {e}"))?;
    if !meta.is_regular_file || meta.len as i64 != file.size {
        return Err("source file changed since scan".to_string());
    }
    let mut opened = src
        .open_read(&src_rel)
        .map_err(|e| format!("source open failed: {e}"))?;
    let source_hash = lgl_scanner::full_hash(&mut opened).map_err(|e| e.to_string())?;
    if let Some(stored) = &file.content_hash
        && stored != &source_hash
    {
        return Err("source file changed since scan".to_string());
    }
    // Parent directories for nested destination paths.
    if let Some((parent, _)) = dest_raw.rsplit_once('/')
        && !parent.is_empty()
    {
        dst.create_dir_all(&RelativePath::new(parent.to_string(), parent.to_string()))
            .map_err(|e| format!("destination directory failed: {e}"))?;
    }
    let mut wrote = false;
    let dest_hash = match dst.stat(&dst_rel) {
        Ok(_) => {
            let mut existing = dst
                .open_read(&dst_rel)
                .map_err(|e| format!("destination open failed: {e}"))?;
            lgl_scanner::full_hash(&mut existing).map_err(|e| e.to_string())?
        }
        Err(FsError::NotFound) => {
            // Fresh handle for the streaming copy (the hashing open
            // above is consumed to EOF).
            let mut copy_src = src
                .open_read(&src_rel)
                .map_err(|e| format!("source open failed: {e}"))?;
            match dst.write_stream(&dst_rel, &mut copy_src) {
                Ok(_) => {
                    wrote = true;
                    // Re-hash what actually landed.
                    let mut landed = dst
                        .open_read(&dst_rel)
                        .map_err(|e| format!("destination open failed: {e}"))?;
                    lgl_scanner::full_hash(&mut landed).map_err(|e| e.to_string())?
                }
                Err(FsError::AlreadyExists) => {
                    // Lost a race: re-read whatever is there and
                    // hash-compare below (pre-existing, not ours).
                    let mut existing = dst
                        .open_read(&dst_rel)
                        .map_err(|e| format!("destination open failed: {e}"))?;
                    lgl_scanner::full_hash(&mut existing).map_err(|e| e.to_string())?
                }
                Err(e) => return Err(format!("destination copy failed: {e}")),
            }
        }
        Err(e) => return Err(format!("destination stat failed: {e}")),
    };
    if dest_hash != source_hash {
        return Err("destination copy verification failed".to_string());
    }
    let dst_meta = dst
        .stat(&dst_rel)
        .map_err(|e| format!("destination stat failed: {e}"))?;
    let mut verify = dst
        .open_read(&dst_rel)
        .map_err(|e| format!("destination open failed: {e}"))?;
    let fp = lgl_scanner::fingerprint(&mut verify, dst_meta.len).map_err(|e| e.to_string())?;
    Ok((dst_meta.len as i64, dst_meta.mtime_ns as i64, fp, wrote))
}

/// Resolve one collection's byte end for staging: the local
/// handle (arc-shared: the s3→local dest write pumps bytes on
/// it), or the s3 store + bucket + prefix. `role` phrases the
/// fail-closed errors like the pre-slice open paths ("${role}
/// root unreadable …" / "${role} is not a local collection").
#[cfg(feature = "s3")]
async fn resolve_end(
    coll: &CollectionRow,
    factory: &WriteFactory,
    role: &'static str,
) -> Result<
    (
        crate::s3_write::StageEnd,
        Option<crate::object_store::WriteStore>,
    ),
    String,
> {
    use crate::s3_write::StageEnd;
    if let Some(root) = coll.root_path.as_deref() {
        let fs = lgl_collfs::open_collection(std::path::Path::new(root), coll.follow_symlinks)
            .map_err(|e| format!("{role} root unreadable: {e}"))?;
        let fs: std::sync::Arc<dyn lgl_collfs::SecureCollectionFs> = fs.into();
        return Ok((StageEnd::Local(fs), None));
    }
    match (coll.s3_bucket.as_deref(), coll.s3_prefix.as_deref()) {
        (Some(bucket), Some(prefix)) => {
            let write = factory
                .store_for_write(coll.s3_region.as_deref(), coll.s3_endpoint.as_deref())
                .await
                .map_err(|e| format!("{role} store unavailable: {e}"))?;
            let end = StageEnd::S3 {
                store: std::sync::Arc::clone(&write.store),
                bucket: bucket.to_string(),
                prefix: prefix.to_string(),
            };
            Ok((end, Some(write)))
        }
        _ => Err(format!("{role} is not a local collection")),
    }
}

/// Stage every hash-verified byte transfer of the plan, then commit
/// in exactly one transaction (physical reuses the transfer commit
/// verbatim, including `file.moved` events; copy inserts rows and
/// emits `file.added` in the scanner's payload shape). Returns the
/// staged list for post-commit source deletes. Any failure carries
/// the staged list so the caller can clean up the destination
/// copies this run wrote before failing the job.
async fn stage_and_commit(
    db: &Db,
    dest: &CollectionRow,
    mode: &str,
    plan: &mut CopyMovePlan,
    files_by_id: &std::collections::HashMap<i64, BookFileRow>,
    factory: &WriteFactory,
) -> Result<Vec<Staged>, (String, Vec<Staged>)> {
    #[cfg(not(feature = "s3"))]
    let dst_fs = {
        let _ = factory;
        let Some(dest_root) = dest.root_path.as_deref() else {
            return Err((
                "destination is not a local collection".to_string(),
                Vec::new(),
            ));
        };
        lgl_collfs::open_collection(std::path::Path::new(dest_root), dest.follow_symlinks)
            .map_err(|e| (format!("destination root unreadable: {e}"), Vec::new()))?
    };
    // Destination end, resolved once (Slice 5): the local handle
    // (as above), or the s3 store plus its write store (the
    // conditional-write probe cell).
    #[cfg(feature = "s3")]
    let (dst_end, dst_write) = resolve_end(dest, factory, "destination")
        .await
        .map_err(|e| (e, Vec::new()))?;
    let mut staged: Vec<Staged> = Vec::new();
    let physical = mode == "physical";
    // One normalized staging loop (physical moves + copy inserts):
    // for a move the stat tuple is ignored (the moved row keeps the
    // identical bytes' stored values — stat freshness comes from
    // the next scan); for a copy it back-fills the new row.
    enum StageKind {
        Move,
        Copy(usize),
    }
    struct StageItem {
        file_id: i64,
        src_collection_id: i64,
        src_raw: String,
        src_norm: String,
        dest_raw: String,
        dest_norm: String,
        kind: StageKind,
        verb: &'static str,
    }
    let mut items: Vec<StageItem> = Vec::with_capacity(plan.moves.len() + plan.copies.len());
    for mv in &plan.moves {
        items.push(StageItem {
            file_id: mv.file_id,
            src_collection_id: mv.from_collection_id,
            src_raw: mv.from_raw.clone(),
            src_norm: mv.from_norm.clone(),
            dest_raw: mv.dest_raw.clone(),
            dest_norm: mv.dest_norm.clone(),
            kind: StageKind::Move,
            verb: "move",
        });
    }
    for (idx, copy) in plan.copies.iter().enumerate() {
        items.push(StageItem {
            file_id: copy.file_id,
            src_collection_id: copy.from_collection_id,
            src_raw: copy.from_raw.clone(),
            src_norm: copy.from_norm.clone(),
            dest_raw: copy.dest_raw.clone(),
            dest_norm: copy.dest_norm.clone(),
            kind: StageKind::Copy(idx),
            verb: "copy",
        });
    }
    for item in &items {
        let file = files_by_id.get(&item.file_id).ok_or_else(|| {
            (
                format!("staged file {} vanished", item.file_id),
                std::mem::take(&mut staged),
            )
        })?;
        let src_coll = db
            .get_collection(item.src_collection_id)
            .await
            .map_err(|e| {
                (
                    format!("source collection read failed: {e}"),
                    std::mem::take(&mut staged),
                )
            })?;
        // One staged copy per item: local→local keeps the sync
        // `stage_file` verbatim (opened handles as before); any
        // s3 side runs through the async dispatcher (Slice 5).
        let (size, mtime_ns, fingerprint, wrote) = {
            #[cfg(not(feature = "s3"))]
            {
                let Some(src_root) = src_coll.root_path.as_deref() else {
                    return Err((
                        "source is not a local collection".to_string(),
                        std::mem::take(&mut staged),
                    ));
                };
                let src_fs = lgl_collfs::open_collection(
                    std::path::Path::new(src_root),
                    src_coll.follow_symlinks,
                )
                .map_err(|e| {
                    (
                        format!("source root unreadable: {e}"),
                        std::mem::take(&mut staged),
                    )
                })?;
                stage_file(&*src_fs, &*dst_fs, file, &item.dest_raw, &item.dest_norm).map_err(
                    |m| {
                        (
                            format!("{} {}: {m}", item.verb, item.dest_raw),
                            std::mem::take(&mut staged),
                        )
                    },
                )?
            }
            #[cfg(feature = "s3")]
            {
                let (src_end, _) = resolve_end(&src_coll, factory, "source")
                    .await
                    .map_err(|e| (e, std::mem::take(&mut staged)))?;
                use crate::s3_write::StageEnd;
                match (&src_end, &dst_end) {
                    (StageEnd::Local(src_fs), StageEnd::Local(dst_fs)) => {
                        stage_file(&**src_fs, &**dst_fs, file, &item.dest_raw, &item.dest_norm)
                            .map_err(|m| {
                                (
                                    format!("{} {}: {m}", item.verb, item.dest_raw),
                                    std::mem::take(&mut staged),
                                )
                            })?
                    }
                    _ => {
                        let dest_rel =
                            RelativePath::new(item.dest_raw.clone(), item.dest_norm.clone());
                        let outcome = crate::s3_write::stage_file_backends(
                            &src_end,
                            &dst_end,
                            file,
                            &dest_rel,
                            dst_write.as_ref(),
                        )
                        .await
                        .map_err(|e| {
                            (
                                format!("{} {}: {}", item.verb, item.dest_raw, e.message()),
                                std::mem::take(&mut staged),
                            )
                        })?;
                        (
                            outcome.size as i64,
                            outcome.mtime_ns as i64,
                            outcome.fingerprint,
                            outcome.wrote,
                        )
                    }
                }
            }
        };
        if let StageKind::Copy(idx) = &item.kind {
            let copy = &mut plan.copies[*idx];
            copy.size = size;
            copy.mtime_ns = mtime_ns;
            copy.fingerprint = fingerprint;
        }
        staged.push(Staged {
            dest_raw: item.dest_raw.clone(),
            dest_norm: item.dest_norm.clone(),
            src_collection_id: item.src_collection_id,
            src_raw: item.src_raw.clone(),
            src_norm: item.src_norm.clone(),
            wrote,
        });
    }
    // Every byte is hash-verified: commit in one transaction.
    let commit = async {
        if physical {
            let transfer_plan = crate::transfer::TransferPlan {
                moves: std::mem::take(&mut plan.moves),
                joins: std::mem::take(&mut plan.joins),
            };
            crate::transfer::apply_plan(db, &transfer_plan).await?;
        } else {
            let mut tx = db.transaction().await?;
            let ids = tx.apply_copies(&plan.copies).await?;
            for (copy, new_id) in plan.copies.iter().zip(&ids) {
                let payload = serde_json::json!({
                    "file_id": new_id,
                    "book_id": copy.dest_book_id,
                })
                .to_string();
                tx.outbox_emit("file.added", &payload).await?;
            }
            tx.commit().await?;
        }
        Ok(())
    };
    // Errors carry the staged list; success keeps it too (physical
    // needs it for source deletes).
    let commit_result: Result<(), lgl_storage::StorageError> = commit.await;
    match commit_result {
        Ok(()) => Ok(staged),
        Err(e) => Err((e.to_string(), std::mem::take(&mut staged))),
    }
}

/// Best-effort removal of destination copies this run wrote after
/// a pre-commit failure (otherwise the next destination scan would
/// adopt them as fresh books). Pre-existing identical copies are
/// never removed; all errors are ignored (defence in depth: the
/// failure itself already left the source authoritative). For an
/// s3 destination the same objects are deleted through the store.
async fn cleanup_staged(dest: &CollectionRow, staged: &[Staged], factory: &WriteFactory) {
    let wrote: Vec<&Staged> = staged.iter().filter(|s| s.wrote).collect();
    if wrote.is_empty() {
        return;
    }
    let Some(dest_root) = dest.root_path.as_deref() else {
        #[cfg(feature = "s3")]
        {
            if let (Some(bucket), Some(prefix)) =
                (dest.s3_bucket.as_deref(), dest.s3_prefix.as_deref())
                && let Ok(write) = factory
                    .store_for_write(dest.s3_region.as_deref(), dest.s3_endpoint.as_deref())
                    .await
            {
                for s in wrote {
                    let key = lgl_s3::object_key(prefix, &s.dest_norm);
                    let _ = write.store.delete(bucket, &key).await;
                }
            }
        }
        #[cfg(not(feature = "s3"))]
        {
            let _ = factory;
        }
        return;
    };
    let Ok(fs) = lgl_collfs::open_collection(std::path::Path::new(dest_root), dest.follow_symlinks)
    else {
        return;
    };
    for s in wrote {
        let _ = fs.remove_file(&RelativePath::new(s.dest_raw.clone(), s.dest_norm.clone()));
    }
}

/// Best-effort source deletes after a physical commit (physical
/// only, including join survivors' sources). A `NotFound` is fine
/// (already gone); any other error is warn-logged but never fails
/// the job: the moved row carries the `transferred_from` marker,
/// so the source scan suppresses the left-over bytes exactly like
/// a reference transfer.
async fn delete_sources_after_commit(
    db: &Db,
    staged: &[Staged],
    joins: &[FileJoin],
    files_by_id: &std::collections::HashMap<i64, BookFileRow>,
    factory: &WriteFactory,
) {
    for s in staged {
        delete_one_source(db, s.src_collection_id, &s.src_raw, &s.src_norm, factory).await;
    }
    for join in joins {
        let Some(file) = files_by_id.get(&join.file_id) else {
            continue;
        };
        delete_one_source(
            db,
            file.collection_id,
            &file.rel_path_raw,
            &file.rel_path_norm,
            factory,
        )
        .await;
    }
}

async fn delete_one_source(
    db: &Db,
    collection_id: i64,
    raw: &str,
    norm: &str,
    factory: &WriteFactory,
) {
    let coll = match db.get_collection(collection_id).await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, "move source delete: collection read failed");
            return;
        }
    };
    #[cfg(not(feature = "s3"))]
    let _ = factory;
    // S3 source: delete the object (post-commit). Like the local
    // leg below, a failure here is warn-logged only — the row
    // carries the transferred_from marker, so the stranded bytes
    // are suppressed by the source scan.
    if coll.root_path.is_none() {
        #[cfg(feature = "s3")]
        {
            if let (Some(bucket), Some(prefix)) =
                (coll.s3_bucket.as_deref(), coll.s3_prefix.as_deref())
            {
                match factory
                    .store_for_write(coll.s3_region.as_deref(), coll.s3_endpoint.as_deref())
                    .await
                {
                    Ok(write) => {
                        let key = lgl_s3::object_key(prefix, norm);
                        if let Err(e) = write.store.delete(bucket, &key).await {
                            tracing::warn!(collection_id, raw, error = %e, "move source delete failed");
                        }
                    }
                    Err(e) => {
                        tracing::warn!(collection_id, raw, error = %e, "move source delete: store unavailable");
                    }
                }
                return;
            }
        }
        tracing::warn!(collection_id, "move source delete: not a local collection");
        return;
    }
    let coll_root = coll.root_path.as_deref().unwrap();
    let Ok(fs) = lgl_collfs::open_collection(std::path::Path::new(coll_root), coll.follow_symlinks)
    else {
        tracing::warn!(collection_id, "move source delete: root unreadable");
        return;
    };
    match fs.remove_file(&RelativePath::new(raw.to_string(), norm.to_string())) {
        Ok(()) => {}
        Err(FsError::NotFound) => {}
        Err(e) => tracing::warn!(collection_id, raw, error = %e, "move source delete failed"),
    }
}

/// Queued `move_files` job execution for `physical`/`copy`
/// (verify-then-commit, mirror of
/// [`crate::transfer::run_transfer_job`]): the initiator's access
/// is re-checked (plan §5.2: a grant revoked since enqueue fails
/// the job with zero writes), the plan is re-resolved against
/// current state, every byte transfer is staged + hash-verified,
/// then one transaction commits; physical source deletes follow.
/// Mid-job failures are permanent stops that name the failing file
/// in the job error (the per-file outcome channel: that file
/// failed, the rest stayed uncommitted in the source), after the
/// staged copies this run wrote are removed.
pub(crate) async fn run_copy_move_job(
    db: &Db,
    payload_json: &str,
    factory: &WriteFactory,
) -> Result<lgl_jobs::JobOutcome, lgl_jobs::HandlerError> {
    use lgl_jobs::{HandlerError, JobOutcome};
    let permanent = |msg: String| HandlerError::permanent(msg);
    let ctx =
        crate::transfer::load_move_job_context(db, payload_json, &["physical", "copy"]).await?;
    let dest = &ctx.dest;
    let mode = ctx.mode.as_str();
    let mut plan = plan_copy_move(db, dest, mode, &ctx.loaded, factory)
        .await
        .map_err(|e| match e {
            TransferReject::Storage(e) => HandlerError::retry(e.to_string()),
            TransferReject::Io(m) => HandlerError::retry(m),
            TransferReject::NotMovable(m) => permanent(m),
        })?;
    let mut files_by_id: std::collections::HashMap<i64, BookFileRow> =
        std::collections::HashMap::new();
    for loaded_book in &ctx.loaded {
        for file in &loaded_book.files {
            files_by_id.insert(file.id, file.clone());
        }
    }
    let joins_snapshot = plan.joins.clone();
    match stage_and_commit(db, dest, mode, &mut plan, &files_by_id, factory).await {
        Ok(staged) => {
            if mode == "physical" {
                delete_sources_after_commit(db, &staged, &joins_snapshot, &files_by_id, factory)
                    .await;
            }
            Ok(JobOutcome::Done)
        }
        Err((message, staged_leftovers)) => {
            cleanup_staged(dest, &staged_leftovers, factory).await;
            Err(permanent(format!(
                "move {mode} -> {} failed, books remain in source: {message}",
                dest.name
            )))
        }
    }
}

/// `move_files` dispatch shared by the server worker (the CLI
/// worker is untouched): the payload's `mode` selects transfer vs
/// physical/copy. Anything else reuses transfer's refusal so a
/// stale payload can never execute as something else.
pub(crate) async fn run_move_files_job(
    db: &Db,
    payload_json: &str,
    factory: &WriteFactory,
) -> Result<lgl_jobs::JobOutcome, lgl_jobs::HandlerError> {
    let v: serde_json::Value = match serde_json::from_str(payload_json) {
        Ok(v) => v,
        Err(e) => {
            return Err(lgl_jobs::HandlerError::permanent(format!(
                "bad payload: {e}"
            )));
        }
    };
    let mode = v.get("mode").and_then(|m| m.as_str()).unwrap_or("");
    match mode {
        "physical" | "copy" => run_copy_move_job(db, payload_json, factory).await,
        _ => crate::transfer::run_transfer_job(db, payload_json, factory).await,
    }
}
