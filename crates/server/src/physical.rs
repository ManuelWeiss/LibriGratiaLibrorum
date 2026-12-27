//! Physical move + copy (`POST /api/v1/books/move`): staged hash-verified copy, then single commit.
//! Same relative path under dest; `physical` needs managed→managed, `copy` needs managed dest.
//! Source bytes delete only after dest hash-verify + commit; idempotent keep on retry.

use lgl_collfs::{FsError, RelativePath};
use lgl_storage::{BookFileRow, CollectionRow, Db, FileCopy, FileJoin, FileMove};

use crate::state::WriteFactory;
use crate::transfer::{
    LoadedBook, TransferReject, alias_holds_bytes, dest_alias, hash_target_book,
};

/// Copy/move plan: re-homed rows (`physical`), collapsed joins, inserted copies.
#[derive(Debug, Default)]
pub(crate) struct CopyMovePlan {
    pub moves: Vec<FileMove>,
    pub joins: Vec<FileJoin>,
    pub copies: Vec<FileCopy>,
}

/// `physical` needs both sides managed; `copy` needs managed dest.
fn mode_allowed(mode: &str, src: &CollectionRow, dest: &CollectionRow) -> bool {
    match mode {
        "physical" => src.mode == "managed" && dest.mode == "managed",
        "copy" => dest.mode == "managed",
        _ => false,
    }
}

/// Stat + hash one source; S3 via object store. Gone/changed → refusal, host I/O → retry.
async fn verify_source(
    src: &CollectionRow,
    file: &BookFileRow,
    factory: &WriteFactory,
) -> Result<String, TransferReject> {
    #[cfg(not(feature = "s3"))]
    let _ = factory;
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

/// Collapse-into-survivor join (source deleted after commit).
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

/// Resolve listed books into a plan: batch-mate/pre-existing aliases collapse (physical) on exact-hash match; missing/already-dest files stay.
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
    // Batch-mate paths claimed earlier: identical bytes alias onto the first row.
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
                // `size`/`mtime_ns`/`fingerprint` filled by the job from dest stat.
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

/// One staged file: identity for post-commit deletes and pre-commit cleanup.
struct Staged {
    dest_raw: String,
    dest_norm: String,
    src_collection_id: i64,
    src_raw: String,
    src_norm: String,
    /// True only when this run created the dest file (pre-existing copies never cleaned).
    wrote: bool,
}

/// Copy + verify source→dest, returning dest stat + fingerprint. Same-hash keep (idempotent retry); different bytes → refusal.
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
            let mut copy_src = src
                .open_read(&src_rel)
                .map_err(|e| format!("source open failed: {e}"))?;
            match dst.write_stream(&dst_rel, &mut copy_src) {
                Ok(_) => {
                    wrote = true;
                    let mut landed = dst
                        .open_read(&dst_rel)
                        .map_err(|e| format!("destination open failed: {e}"))?;
                    lgl_scanner::full_hash(&mut landed).map_err(|e| e.to_string())?
                }
                Err(FsError::AlreadyExists) => {
                    // Lost race: hash-compare winner (pre-existing, not ours).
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

/// Resolve one collection's byte end: local handle or s3 store + bucket + prefix.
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

/// Stage all hash-verified transfers, then commit in one transaction. Failures carry the staged list for cleanup.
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
    #[cfg(feature = "s3")]
    let (dst_end, dst_write) = resolve_end(dest, factory, "destination")
        .await
        .map_err(|e| (e, Vec::new()))?;
    let mut staged: Vec<Staged> = Vec::new();
    let physical = mode == "physical";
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
    let commit_result: Result<(), lgl_storage::StorageError> = commit.await;
    match commit_result {
        Ok(()) => Ok(staged),
        Err(e) => Err((e.to_string(), std::mem::take(&mut staged))),
    }
}

/// Best-effort removal of dest copies this run wrote after pre-commit failure; pre-existing copies never removed.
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

/// Best-effort source deletes after physical commit; errors warn-log only (`transferred_from` suppresses leftovers).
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

/// `move_files` job for `physical`/`copy`: initiator re-checked, plan re-resolved, stage + hash-verify, one commit.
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

/// `move_files` dispatch: payload `mode` selects transfer vs physical/copy; unknown reuses transfer's refusal.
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
