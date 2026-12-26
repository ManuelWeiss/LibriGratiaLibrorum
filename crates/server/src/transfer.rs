//! Reference transfer (plan §2.2): plan resolution + job execution.
//!
//! One module with the HTTP handler (`book_move.rs`): the `transfer`
//! mode is shared by the request-time validation (all-or-nothing,
//! 404/422 matrix answered before anything is enqueued) and the
//! queued `move_files` job (the initiator's access re-checked, the
//! destination re-verified, then one transaction commits — verify-
//! then-commit, so a failure leaves every book in its source). No
//! bytes are copied: each present file must verifiably exist under
//! the destination root (overlapping/nested roots), proven with
//! `SecureCollectionFs` + a full `blake3` hash match against the
//! stored `content_hash`.
//!
//! Resurrection: after the transfer the bytes still sit under the
//! source root, where a plain rescan would re-add them as new books
//! (the scan finds no source-collection row, and its duplicate join
//! is collection-scoped). The moved row (or the surviving destination
//! alias) carries a `transferred_from_json` marker entry for the
//! source, and the scanner skips an exactly matching candidate
//! (path + full hash) — see `scanner/src/scan.rs`. That marker is
//! the mechanism; generation rules only gate missing-marking.

use lgl_storage::{BookFileRow, BookRow, CollectionRow, Db, FileJoin, FileMove, StorageError};

use crate::state::WriteFactory;

/// Everything the two entry points (request and job) share: the
/// plan a whole-book transfer must apply.
#[derive(Debug, Default)]
pub(crate) struct TransferPlan {
    pub moves: Vec<FileMove>,
    pub joins: Vec<FileJoin>,
}

/// Why a transfer cannot be planned. HTTP maps every failure to the
/// generic 422 `not_editable` (no oracle: the reason never reaches
/// the caller); the job reuses the message verbatim.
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

/// One listed book loaded for planning: the row plus every file row
/// (any status; only `present` files ever move).
pub(crate) struct LoadedBook {
    pub book: BookRow,
    pub files: Vec<BookFileRow>,
}

/// Destination-relative path of one file under a source collection
/// whose bytes must be verifiable under the destination root. Pure
/// path math: absolute path = source root + raw, dest-relative =
/// strip the destination root prefix. `None` when the file is not
/// under the destination root (reference transfer is not applicable
/// — use copy, a later slice — never fabricate a path).
///
/// When at least one side is s3 (Slice 5) there is no root overlap
/// to strip (the collections live in different worlds): the
/// same-relative-path layout applies — exactly `physical`'s
/// placement rule — and the "(un)verifiable" question moves to
/// [`verify_present_under_dest`]'s s3 arm (the object at
/// `<prefix>/<norm>`).
fn dest_rel_path(
    src: &CollectionRow,
    dst: &CollectionRow,
    file: &BookFileRow,
) -> Option<(String, String)> {
    use unicode_normalization::UnicodeNormalization as _;
    let (Some(src_root), Some(dst_root)) = (src.root_path.as_ref(), dst.root_path.as_ref()) else {
        // At least one side is s3: same relative path under the
        // destination (the physical-copy layout).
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

/// Why a destination verification failed. Every variant is a refusal
/// (not a retry): the bytes verification gates on (root, size, full
/// hash) either match or they do not — retries cannot change them.
#[derive(Debug)]
pub(crate) enum VerifyError {
    NotThere,
    BytesChanged,
    Io(String),
}

/// Verify one destination path: exists (regular file only), same size,
/// same full content hash. Returns the computed hash (the ground
/// truth for dedup, even when the stored row has none yet).
/// The s3 arm applies the same checks through the object store
/// (`stat` + whole-object hash at `<prefix>/<norm>`).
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

/// Pre-existing destination rows at the alias path (shared by the
/// transfer and physical/copy planners): one row must own the
/// (raw, norm) pair; either side occupied without the other (or by
/// two different rows) is a collision.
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

/// Do the bytes verified at the destination path agree with an
/// alias row? A legacy row without a stored hash adopts the
/// verified hash (mirror scan refresh).
pub(crate) fn alias_holds_bytes(alias: &BookFileRow, verified_hash: &str) -> bool {
    match &alias.content_hash {
        Some(h) => h == verified_hash,
        None => true,
    }
}

/// The destination book a moved/copied file joins: the first
/// non-hidden destination book already tracking identical bytes
/// (exact-hash dedup, mirror of the scanner's duplicate-join), else
/// the source book itself. Hidden books never win (they are not
/// user-visible); the source book is excluded from the candidate
/// list by identity, not by id equality across collections.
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

/// Resolve every listed book into a transfer plan (single pass over
/// the present files; destination dedup mirrors the scanner's exact-
/// hash duplicate-join: a transferred file joins an existing
/// destination book on exact content-hash match instead of creating
/// duplicate-bytes books). Missing files never move (split
/// precedent). Files already in the destination stay put.
pub(crate) async fn plan_transfer(
    db: &Db,
    dest: &CollectionRow,
    books: &[LoadedBook],
    factory: &WriteFactory,
) -> Result<TransferPlan, TransferReject> {
    let mut plan = TransferPlan::default();
    // Destination rel paths already claimed by an earlier planned
    // move: `(file_id, verified_hash)` of that move. Two source rows
    // of identical bytes aliasing onto one destination path join the
    // first move's row instead of colliding with it.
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
            // Batch-mate alias: an earlier planned move claims this
            // destination path with the same bytes — join its row.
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
            // Pre-existing destination rows at the alias path (the
            // dest collection already scanned this file).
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
                // The bytes already have one row in the destination:
                // collapse the source row into it (same-book or join).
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
            // No alias at this path: re-home the row, joining an
            // existing destination book on exact-hash match when the
            // dest collection already tracks the same bytes.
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
                // The verified hash is ground truth for the entry (a
                // null stored hash adopts it via the move's COALESCE).
                entry_collection_id: file.collection_id,
                entry_raw: file.rel_path_raw.clone(),
                entry_norm: file.rel_path_norm.clone(),
                entry_hash: verified_hash,
            });
        }
    }
    Ok(plan)
}

/// Commit a resolved plan in one transaction, emitting one
/// `file.moved` outbox event per re-homed file (the moved rows are
/// the facts: collection + path changed under the same file id; the
/// filter hides `from`/`to` from SSE). Join deletes carry no event
/// (their row vanishes; the surviving row speaks for the bytes).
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

/// Everything the two `move_files` job runners share: payload
/// shape, destination resolution, and the initiator's re-checked
/// access (plan §5.2: permissions re-evaluated at execution — a
/// grant revoked since enqueue fails the job with zero writes) plus
/// the loaded books. `allowed_modes` is the admission list each
/// runner keeps (transfer: `["transfer"]`; physical/copy:
/// `["physical", "copy"]`).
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
    // Visibility first (the 404 equivalent), then source-read on
    // every present file, mirroring the request-time matrix.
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

/// Queued `move_files` job execution (verify-then-commit): the
/// initiator's access is re-checked (plan §5.2: permissions
/// re-checked at execution — a grant revoked since enqueue fails the
/// job with zero writes), the plan is re-resolved against current
/// state, and one transaction commits. A job that already landed
/// (crash between commit and completion) re-resolves against the new
/// state and completes as a no-op.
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
