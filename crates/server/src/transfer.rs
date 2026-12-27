//! Reference transfer: plan resolution + job execution (verify-then-commit; no bytes copied).
//! Each present file must verifiably exist under dest (hash match); `transferred_from` marker suppresses rescan resurrection.

use lgl_storage::{BookFileRow, BookRow, CollectionRow, Db, FileJoin, FileMove, StorageError};

use crate::state::WriteFactory;

/// Plan shared by request + job entries.
#[derive(Debug, Default)]
pub(crate) struct TransferPlan {
    pub moves: Vec<FileMove>,
    pub joins: Vec<FileJoin>,
}

/// Plan failure; HTTP maps to generic 422 `not_editable` (no oracle).
#[derive(Debug)]
pub(crate) enum TransferReject {
    NotMovable(String),
    Storage(StorageError),
    Io(String),
}

impl From<StorageError> for TransferReject {
    fn from(e: StorageError) -> Self {
        Self::Storage(e)
    }
}

/// One listed book (row + all file rows; only `present` ever move).
pub(crate) struct LoadedBook {
    pub book: BookRow,
    pub files: Vec<BookFileRow>,
}

/// Dest-relative path for a file verifiable under dest; s3 side uses same-relative-path layout. `None` when not under dest.
fn dest_rel_path(
    src: &CollectionRow,
    dst: &CollectionRow,
    file: &BookFileRow,
) -> Option<(String, String)> {
    use unicode_normalization::UnicodeNormalization as _;
    let (Some(src_root), Some(dst_root)) = (src.root_path.as_ref(), dst.root_path.as_ref()) else {
        // s3 side: same relative path.
        let raw = file.rel_path_raw.clone();
        lgl_collfs::check_components(&raw).ok()?;
        let norm: String = file.rel_path_norm.clone();
        return Some((raw, norm));
    };
    let abs = std::path::PathBuf::from(src_root).join(&file.rel_path_raw);
    let under = abs.strip_prefix(std::path::PathBuf::from(dst_root)).ok()?;
    if under.as_os_str().is_empty() {
        return None;
    }
    let mut raw_parts = Vec::new();
    for comp in under.components() {
        let std::path::Component::Normal(part) = comp else {
            return None;
        };
        raw_parts.push(part.to_str()?);
    }
    let raw = raw_parts.join("/");
    lgl_collfs::check_components(&raw).ok()?;
    let norm: String = raw.nfc().collect();
    Some((raw, norm))
}

/// Destination-verification failure (all refusals, not retries).
#[derive(Debug)]
pub(crate) enum VerifyError {
    NotThere,
    BytesChanged,
    Io(String),
}

/// Verify one dest path (regular + size + full hash); s3 arm via store (`<prefix>/<norm>`).
async fn verify_present_under_dest(
    dst: &CollectionRow,
    raw: &str,
    norm: &str,
    expected_hash: Option<&str>,
    expected_size: i64,
    factory: &WriteFactory,
) -> Result<String, VerifyError> {
    #[cfg(not(feature = "s3"))]
    let _ = factory;
    use std::io::Read as _;
    if dst.root_path.is_none() {
        #[cfg(feature = "s3")]
        {
            if let (Some(bucket), Some(prefix)) =
                (dst.s3_bucket.as_deref(), dst.s3_prefix.as_deref())
            {
                let write = factory
                    .store_for_write(dst.s3_region.as_deref(), dst.s3_endpoint.as_deref())
                    .await
                    .map_err(|e| VerifyError::Io(e.to_string()))?;
                let key = lgl_s3::object_key(prefix, norm);
                return crate::s3_write::verify_s3_bytes(
                    &*write.store,
                    bucket,
                    &key,
                    expected_hash,
                    expected_size,
                )
                .await
                .map(|v| v.hash)
                .map_err(|f| match f {
                    crate::s3_write::VerifyFail::NotThere => VerifyError::NotThere,
                    crate::s3_write::VerifyFail::Changed => VerifyError::BytesChanged,
                    crate::s3_write::VerifyFail::Io(m) => VerifyError::Io(m),
                });
            }
        }
        return Err(VerifyError::NotThere);
    }
    let dst_root = dst.root_path.as_deref().unwrap();
    let fs = lgl_collfs::open_collection(std::path::Path::new(dst_root), dst.follow_symlinks)
        .map_err(|e| VerifyError::Io(e.to_string()))?;
    let rel = lgl_collfs::RelativePath {
        raw: raw.to_string(),
        norm: norm.to_string(),
    };
    let meta = fs.stat(&rel).map_err(|e| match e {
        lgl_collfs::FsError::Io(_) => VerifyError::BytesChanged,
        _ => VerifyError::NotThere,
    })?;
    if !meta.is_regular_file || meta.len as i64 != expected_size {
        return Err(VerifyError::BytesChanged);
    }
    let mut opened = fs.open_read(&rel).map_err(|_| VerifyError::NotThere)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = opened
            .read(&mut buf)
            .map_err(|e| VerifyError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let computed = hasher.finalize().to_hex().to_string();
    if expected_hash.is_some_and(|h| h != computed) {
        return Err(VerifyError::BytesChanged);
    }
    Ok(computed)
}

/// Pre-existing dest rows at alias path; one row must own (raw, norm) or it is a collision.
pub(crate) async fn dest_alias(
    db: &Db,
    dest_collection_id: i64,
    dest_raw: &str,
    dest_norm: &str,
) -> Result<Option<BookFileRow>, TransferReject> {
    let by_raw = db.file_at_path(dest_collection_id, dest_raw).await?;
    let by_norm = db.file_at_norm(dest_collection_id, dest_norm).await?;
    let row = match (by_raw, by_norm) {
        (Some(r), None) => Some(r),
        (Some(r), Some(n)) if n.id == r.id => Some(r),
        (Some(_), Some(_)) | (None, Some(_)) => {
            return Err(TransferReject::NotMovable(
                "destination path collides".to_string(),
            ));
        }
        (None, None) => None,
    };
    Ok(row)
}

/// Verified bytes vs alias row; legacy row without hash adopts verified hash.
pub(crate) fn alias_holds_bytes(alias: &BookFileRow, verified_hash: &str) -> bool {
    match &alias.content_hash {
        Some(h) => h == verified_hash,
        None => true,
    }
}

/// Dest book to join: first non-hidden book tracking identical bytes, else source book.
pub(crate) async fn hash_target_book(
    db: &Db,
    dest_collection_id: i64,
    verified_hash: &str,
    book_id: i64,
) -> Result<i64, TransferReject> {
    match db
        .find_present_by_hash(dest_collection_id, verified_hash)
        .await
    {
        Err(e) => Err(TransferReject::Storage(e)),
        Ok(cands) => {
            let mut target = book_id;
            for cand in cands {
                if cand.book_id == book_id {
                    continue;
                }
                let cand_book = db.get_book(cand.book_id).await?;
                if cand_book.hidden {
                    continue;
                }
                target = cand.book_id;
                break;
            }
            Ok(target)
        }
    }
}

/// Resolve listed books into a plan; missing/already-dest files stay.
pub(crate) async fn plan_transfer(
    db: &Db,
    dest: &CollectionRow,
    books: &[LoadedBook],
    factory: &WriteFactory,
) -> Result<TransferPlan, TransferReject> {
    let mut plan = TransferPlan::default();
    // Batch-mate paths claimed earlier: identical bytes join the first row.
    let mut planned: std::collections::HashMap<String, (i64, String)> = Default::default();
    for loaded in books {
        let book_id = loaded.book.id;
        for file in loaded.files.iter().filter(|f| f.status == "present") {
            if file.collection_id == dest.id {
                continue;
            }
            let src = db.get_collection(file.collection_id).await?;
            let Some((dest_raw, dest_norm)) = dest_rel_path(&src, dest, file) else {
                return Err(TransferReject::NotMovable(
                    "file is not under the destination root".to_string(),
                ));
            };
            let verified_hash = verify_present_under_dest(
                dest,
                &dest_raw,
                &dest_norm,
                file.content_hash.as_deref(),
                file.size,
                factory,
            )
            .await
            .map_err(|e| match e {
                VerifyError::Io(msg) => TransferReject::Io(msg),
                _ => TransferReject::NotMovable(
                    "file is not verifiably under the destination root".to_string(),
                ),
            })?;
            if let Some((first_file, first_hash)) = planned.get(&dest_raw) {
                if *first_hash != verified_hash {
                    return Err(TransferReject::NotMovable(
                        "destination path is shared by different bytes".to_string(),
                    ));
                }
                plan.joins.push(FileJoin {
                    file_id: file.id,
                    survivor_file_id: *first_file,
                    entry_collection_id: file.collection_id,
                    entry_raw: file.rel_path_raw.clone(),
                    entry_norm: file.rel_path_norm.clone(),
                    entry_hash: verified_hash.clone(),
                });
                continue;
            }
            if let Some(alias) = dest_alias(db, dest.id, &dest_raw, &dest_norm).await? {
                if alias.status != "present" {
                    return Err(TransferReject::NotMovable(
                        "destination path has a stale row".to_string(),
                    ));
                }
                if !alias_holds_bytes(&alias, &verified_hash) {
                    return Err(TransferReject::NotMovable(
                        "destination path holds different bytes".to_string(),
                    ));
                }
                plan.joins.push(FileJoin {
                    file_id: file.id,
                    survivor_file_id: alias.id,
                    entry_collection_id: file.collection_id,
                    entry_raw: file.rel_path_raw.clone(),
                    entry_norm: file.rel_path_norm.clone(),
                    entry_hash: verified_hash,
                });
                continue;
            }
            let target_book_id = hash_target_book(db, dest.id, &verified_hash, book_id).await?;
            planned.insert(dest_raw.clone(), (file.id, verified_hash.clone()));
            plan.moves.push(FileMove {
                file_id: file.id,
                from_book_id: book_id,
                from_collection_id: file.collection_id,
                from_raw: file.rel_path_raw.clone(),
                from_norm: file.rel_path_norm.clone(),
                dest_book_id: target_book_id,
                dest_collection_id: dest.id,
                dest_raw,
                dest_norm,
                verified_hash: verified_hash.clone(),
                entry_collection_id: file.collection_id,
                entry_raw: file.rel_path_raw.clone(),
                entry_norm: file.rel_path_norm.clone(),
                entry_hash: verified_hash,
            });
        }
    }
    Ok(plan)
}

/// Commit a plan in one transaction (`file.moved` per re-homed file; joins emit none).
pub(crate) async fn apply_plan(db: &Db, plan: &TransferPlan) -> Result<(), StorageError> {
    let mut tx = db.transaction().await?;
    tx.transfer_books(&plan.moves, &plan.joins).await?;
    for mv in &plan.moves {
        let payload = serde_json::json!({
            "file_id": mv.file_id,
            "book_id": mv.dest_book_id,
            "from": mv.from_raw,
            "to": mv.dest_raw,
        })
        .to_string();
        tx.outbox_emit("file.moved", &payload).await?;
    }
    tx.commit().await
}

/// Shared `move_files` job context: payload, dest, initiator re-checked access (revoked → zero-write fail).
pub(crate) struct MoveJobContext {
    pub mode: String,
    pub dest: CollectionRow,
    pub loaded: Vec<LoadedBook>,
}

pub(crate) async fn load_move_job_context(
    db: &Db,
    payload_json: &str,
    allowed_modes: &[&str],
) -> Result<MoveJobContext, lgl_jobs::HandlerError> {
    use lgl_jobs::HandlerError;
    let permanent = |msg: String| HandlerError::permanent(msg);
    let v: serde_json::Value =
        serde_json::from_str(payload_json).map_err(|e| permanent(format!("bad payload: {e}")))?;
    let mode = v.get("mode").and_then(|m| m.as_str()).unwrap_or("");
    if !allowed_modes.contains(&mode) {
        return Err(permanent(format!("unsupported mode: {mode}")));
    }
    let dest_name = v
        .get("dest_collection")
        .and_then(|c| c.as_str())
        .ok_or_else(|| permanent("missing dest_collection".to_string()))?;
    let book_uuids: Vec<String> = v
        .get("book_uuids")
        .and_then(|b| b.as_array())
        .ok_or_else(|| permanent("missing book_uuids".to_string()))?
        .iter()
        .filter_map(|u| u.as_str().map(str::to_string))
        .collect();
    if book_uuids.is_empty() {
        return Err(permanent("no books".to_string()));
    }
    let by_user_id = v
        .get("by_user_id")
        .and_then(|u| u.as_i64())
        .ok_or_else(|| permanent("missing by_user_id".to_string()))?;
    let dest = db
        .get_collection_by_name(dest_name)
        .await
        .map_err(|_| permanent(format!("collection {dest_name} not found")))?;
    let initiator = db
        .get_user(by_user_id)
        .await
        .map_err(|_| permanent("initiating user not found".to_string()))?;
    if initiator.disabled {
        return Err(permanent("initiating user disabled".to_string()));
    }
    let role = lgl_auth::Role::from_db(&initiator.role)
        .ok_or_else(|| permanent("initiating user has unknown role".to_string()))?;
    let ctx = lgl_auth::AuthnContext {
        user_id: initiator.id,
        username: initiator.username.clone(),
        role,
        token_scopes: None,
        credential: "move-files-job".to_string(),
    };
    let authz = lgl_auth::DbAuthz::new(db.clone());
    let can_write = authz
        .can_write_collection(&ctx, dest.id)
        .await
        .map_err(|e| HandlerError::retry(e.to_string()))?;
    if !can_write {
        return Err(permanent(
            "initiator lost write on the destination".to_string(),
        ));
    }
    // Visibility first, then source-read per present file.
    let mut loaded: Vec<LoadedBook> = Vec::with_capacity(book_uuids.len());
    for uuid in &book_uuids {
        let visible = db
            .visible_book_detail(ctx.user_id, ctx.is_admin(), uuid)
            .await
            .map_err(|e| HandlerError::retry(e.to_string()))?;
        if visible.is_none() {
            return Err(permanent(format!("book {uuid} not visible to initiator")));
        }
        let book = db
            .get_book_by_uuid(uuid)
            .await
            .map_err(|e| HandlerError::retry(e.to_string()))?;
        let files = db
            .list_book_files(book.id)
            .await
            .map_err(|e| HandlerError::retry(e.to_string()))?;
        for file in files.iter().filter(|f| f.status == "present") {
            let can_read = authz
                .can_read_collection(&ctx, file.collection_id)
                .await
                .map_err(|e| HandlerError::retry(e.to_string()))?;
            if !can_read {
                return Err(permanent(
                    "initiator lost read on a source collection".to_string(),
                ));
            }
        }
        loaded.push(LoadedBook { book, files });
    }
    Ok(MoveJobContext {
        mode: mode.to_string(),
        dest,
        loaded,
    })
}

/// `move_files` job (verify-then-commit): initiator re-checked, plan re-resolved, one commit.
pub(crate) async fn run_transfer_job(
    db: &Db,
    payload_json: &str,
    factory: &WriteFactory,
) -> Result<lgl_jobs::JobOutcome, lgl_jobs::HandlerError> {
    use lgl_jobs::{HandlerError, JobOutcome};
    let permanent = |msg: String| HandlerError::permanent(msg);
    let ctx = load_move_job_context(db, payload_json, &["transfer"]).await?;
    let dest = &ctx.dest;
    let plan = plan_transfer(db, dest, &ctx.loaded, factory)
        .await
        .map_err(|e| match e {
            TransferReject::Storage(StorageError::InvalidInput(m)) => permanent(m),
            TransferReject::Storage(other) => HandlerError::retry(other.to_string()),
            TransferReject::Io(m) => HandlerError::retry(m),
            TransferReject::NotMovable(m) => permanent(m),
        })?;
    apply_plan(db, &plan).await.map_err(|e| match e {
        StorageError::InvalidInput(m) => permanent(m),
        other => HandlerError::retry(other.to_string()),
    })?;
    Ok(JobOutcome::Done)
}
