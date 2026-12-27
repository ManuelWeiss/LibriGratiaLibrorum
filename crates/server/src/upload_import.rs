//! Quarantine → managed-collection import (uploads + watched): hash-dedupe, no-clobber flat placement, re-hash, one DB transaction.
//! Destination: `uploads_collection` NAME when set, else first writable managed (uploads) / first managed (watched); never readonly (400).

use std::path::Path;

use axum::response::Response;
use lgl_collfs::{FsError, RelativePath};
use lgl_formats::{RawMetadata, clean_text_field, sort_key};

use crate::errors::{internal_error, not_found_response, problem};
use crate::state::WriteFactory;
use crate::upload_validate::ValidatedUpload;

/// Who initiated the import (audit log only).
pub(crate) struct ImportActor {
    pub user_id: Option<i64>,
}

pub(crate) struct ImportOutcome {
    pub book_uuid: String,
    pub file_id: i64,
    pub deduplicated: bool,
}

/// Resolve uploads destination: invisible/nonexistent → identical 404; visible non-writable-managed → 400.
pub(crate) async fn resolve_upload_collection(
    db: &lgl_storage::Db,
    ctx: &lgl_auth::AuthnContext,
    uploads_collection: &Option<String>,
) -> Result<lgl_storage::CollectionRow, Response> {
    if let Some(name) = uploads_collection {
        let coll = match db.get_collection_by_name(name).await {
            Ok(c) => c,
            Err(lgl_storage::StorageError::NotFound(_)) => return Err(not_found_response()),
            Err(e) => {
                tracing::warn!(error = %e, "upload collection lookup failed");
                return Err(internal_error());
            }
        };
        let authz = lgl_auth::DbAuthz::new(db.clone());
        let can_read = match authz.can_read_collection(ctx, coll.id).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "upload read check failed");
                return Err(internal_error());
            }
        };
        if !can_read {
            return Err(not_found_response());
        }
        let can_write = match authz.can_write_collection(ctx, coll.id).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "upload write check failed");
                return Err(internal_error());
            }
        };
        // Configured s3 eligible when named; unconfigured pick stays local-only.
        if !can_write || coll.mode != "managed" || !matches!(coll.backend.as_str(), "local" | "s3")
        {
            return Err(problem(
                axum::http::StatusCode::BAD_REQUEST,
                "invalid_input",
                "no writable managed collection for upload",
            ));
        }
        return Ok(coll);
    }
    let rows = match db.visible_collections(ctx.user_id, ctx.is_admin()).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "upload collections list failed");
            return Err(internal_error());
        }
    };
    // First writable managed local wins (s3 never by name-order accident).
    let picked = rows
        .iter()
        .find(|r| r.mode == "managed" && r.level == "write" && r.backend == "local");
    match picked {
        Some(v) => db.get_collection(v.id).await.map_err(|e| {
            tracing::warn!(error = %e, "upload collection decode failed");
            internal_error()
        }),
        None => Err(problem(
            axum::http::StatusCode::BAD_REQUEST,
            "invalid_input",
            "no writable managed collection for upload",
        )),
    }
}

/// Resolve watched destination: configured name else first managed; missing → config error, logged only.
pub(crate) async fn resolve_watched_collection(
    db: &lgl_storage::Db,
    uploads_collection: &Option<String>,
) -> Option<lgl_storage::CollectionRow> {
    if let Some(name) = uploads_collection {
        match db.get_collection_by_name(name).await {
            Ok(coll)
                if coll.mode == "managed" && matches!(coll.backend.as_str(), "local" | "s3") =>
            {
                return Some(coll);
            }
            Ok(_) => {
                tracing::warn!(
                    "watched import destination {name:?} is not a managed local/s3 collection; skipping poll batch"
                );
                return None;
            }
            Err(e) => {
                tracing::warn!(error = %e, "watched import collection lookup failed");
                return None;
            }
        }
    }
    let all = match db.list_collections().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "watched import collection list failed");
            return None;
        }
    };
    // First managed local by name (s3 needs explicit configured name).
    all.into_iter()
        .find(|c| c.mode == "managed" && c.backend == "local")
}

/// Import one validated quarantine file: hash dedupe, no-clobber placement, DB commit. File first, row second (crash leaves untracked file, never row-on-missing-bytes).
pub(crate) async fn import_validated(
    db: &lgl_storage::Db,
    data_dir: &Path,
    coll: &lgl_storage::CollectionRow,
    validated: &ValidatedUpload,
    stem: &str,
    actor: &ImportActor,
    factory: &WriteFactory,
) -> Result<ImportOutcome, Response> {
    #[cfg(not(feature = "s3"))]
    let _ = factory;
    // Dedupe within this collection only (cross-collection hash must not leak).
    let dup = match db
        .find_present_by_hash(coll.id, &validated.content_hash)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "upload dedupe lookup failed");
            return Err(internal_error());
        }
    };
    if let Some(existing) = dup.first() {
        let book = match db.get_book(existing.book_id).await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e, "upload dedupe book lookup failed");
                return Err(internal_error());
            }
        };
        audit(actor, coll, validated, &book.uuid, existing.id, true);
        return Ok(ImportOutcome {
            book_uuid: book.uuid,
            file_id: existing.id,
            deduplicated: true,
        });
    }
    #[cfg(feature = "s3")]
    if coll.backend == "s3" {
        return import_validated_s3(db, data_dir, coll, validated, stem, actor, factory).await;
    }
    let Some(coll_root) = coll.root_path.as_deref() else {
        tracing::warn!("upload destination is not a local collection");
        return Err(internal_error());
    };
    let fs = match lgl_collfs::open_collection(Path::new(coll_root), coll.follow_symlinks) {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!(error = %e, "upload collection open failed");
            return Err(internal_error());
        }
    };
    // Unique flat placement: next suffix on disk or DB collision; never overwrite.
    let rel = place_file(db, &*fs, coll, validated, stem).await?;
    let rel_ref = RelativePath {
        raw: rel.clone(),
        norm: {
            use unicode_normalization::UnicodeNormalization;
            rel.nfc().collect()
        },
    };
    // Re-hash dest copy (must equal quarantine hash; mismatch removes staged copy).
    let dest_hash = {
        let mut opened = match fs.open_read(&rel_ref) {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!(error = %e, "upload dest reopen failed");
                let _ = fs.remove_file(&rel_ref);
                return Err(internal_error());
            }
        };
        let mut sha = blake3::Hasher::new();
        {
            use std::io::Read as _;
            let mut buf = [0u8; 65_536];
            loop {
                let n = opened.read(&mut buf).map_err(|e| {
                    tracing::warn!(error = %e, "upload dest hash read failed");
                    let _ = fs.remove_file(&rel_ref);
                    internal_error()
                })?;
                if n == 0 {
                    break;
                }
                sha.update(&buf[..n]);
            }
        }
        sha.finalize().to_hex().to_string()
    };
    if dest_hash != validated.content_hash {
        tracing::warn!("upload dest hash mismatch; removing staged copy");
        let _ = fs.remove_file(&rel_ref);
        return Err(internal_error());
    }
    let meta = match fs.stat(&rel_ref) {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(error = %e, "upload dest stat failed");
            let _ = fs.remove_file(&rel_ref);
            return Err(internal_error());
        }
    };
    let inserted =
        insert_imported(db, data_dir, coll, validated, &rel, &rel_ref.norm, &meta).await?;
    audit(
        actor,
        coll,
        validated,
        &inserted.book_uuid,
        inserted.file_id,
        false,
    );
    Ok(inserted)
}

/// Import into an s3 collection: no-clobber placement + re-hash, same DB commit; logs sanitized only.
#[cfg(feature = "s3")]
async fn import_validated_s3(
    db: &lgl_storage::Db,
    data_dir: &Path,
    coll: &lgl_storage::CollectionRow,
    validated: &ValidatedUpload,
    stem: &str,
    actor: &ImportActor,
    factory: &WriteFactory,
) -> Result<ImportOutcome, Response> {
    let (Some(bucket), Some(prefix)) = (coll.s3_bucket.as_deref(), coll.s3_prefix.as_deref())
    else {
        tracing::warn!("upload destination s3 collection lacks bucket/prefix");
        return Err(internal_error());
    };
    let write = match factory
        .store_for_write(coll.s3_region.as_deref(), coll.s3_endpoint.as_deref())
        .await
    {
        Ok(w) => w,
        Err(e) => {
            tracing::warn!(error = %e, "upload store unavailable");
            return Err(internal_error());
        }
    };
    let (rel, norm, outcome) =
        match crate::s3_write::place_upload_s3(db, &write, bucket, prefix, coll, validated, stem)
            .await
        {
            Ok(v) => v,
            Err(crate::s3_write::StageError::Store(token)) => {
                tracing::warn!(error = %token, "upload s3 placement failed");
                return Err(internal_error());
            }
            Err(verify) => {
                tracing::warn!(
                    error = %verify.message(),
                    "upload s3 placement failed"
                );
                return Err(internal_error());
            }
        };
    // Row stat from verified landed object; fingerprint from quarantine (same bytes).
    let meta = lgl_collfs::FileMetadata {
        len: outcome.size,
        mtime_ns: outcome.mtime_ns,
        is_regular_file: true,
        dev: 0,
        ino: 0,
    };
    let inserted = insert_imported(db, data_dir, coll, validated, &rel, &norm, &meta).await?;
    audit(
        actor,
        coll,
        validated,
        &inserted.book_uuid,
        inserted.file_id,
        false,
    );
    Ok(inserted)
}

async fn place_file(
    db: &lgl_storage::Db,
    fs: &dyn lgl_collfs::SecureCollectionFs,
    coll: &lgl_storage::CollectionRow,
    validated: &ValidatedUpload,
    stem: &str,
) -> Result<String, Response> {
    let base = crate::upload_validate::dest_rel_path(stem, validated.format);
    let stem_only = stem.to_string();
    let ext = validated.format.as_str().to_string();
    let mut attempt: u32 = 0;
    loop {
        let candidate = if attempt == 0 {
            base.clone()
        } else {
            format!("{stem_only}-{attempt}.{ext}")
        };
        attempt += 1;
        if attempt > 100 {
            return Err(internal_error());
        }
        // Fast-path DB collision (raw/norm present → next suffix, no disk touch).
        let norm: String = {
            use unicode_normalization::UnicodeNormalization;
            candidate.nfc().collect()
        };
        if db
            .file_at_path(coll.id, &candidate)
            .await
            .is_ok_and(|v| v.is_some())
            || db
                .file_at_norm(coll.id, &norm)
                .await
                .is_ok_and(|v| v.is_some())
        {
            continue;
        }
        let mut src = match std::fs::File::open(&validated.quarantine_path) {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(error = %e, "upload quarantine read failed");
                return Err(internal_error());
            }
        };
        let rel = RelativePath {
            raw: candidate.clone(),
            norm,
        };
        match fs.write_stream(&rel, &mut src) {
            Ok(_) => return Ok(candidate),
            Err(FsError::AlreadyExists) => continue,
            Err(FsError::UnsafePath) => {
                return Err(internal_error());
            }
            Err(e) => {
                tracing::warn!(error = %e, "upload dest write failed");
                return Err(internal_error());
            }
        }
    }
}

async fn insert_imported(
    db: &lgl_storage::Db,
    data_dir: &Path,
    coll: &lgl_storage::CollectionRow,
    validated: &ValidatedUpload,
    rel: &str,
    norm: &str,
    meta: &lgl_collfs::FileMetadata,
) -> Result<ImportOutcome, Response> {
    let md = &validated.metadata;
    let title = md.title.clone().unwrap_or_else(|| {
        clean_text_field(
            stem_of_file(rel),
            lgl_formats::ParseLimits::default().max_field_len,
        )
        .unwrap_or_default()
    });
    let mut tx = match db.transaction().await {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(error = %e, "upload tx begin failed");
            return Err(internal_error());
        }
    };
    let book = match tx
        .insert_book(
            &title,
            &sort_key(&title),
            md.series.as_deref(),
            md.series_index,
            md.publisher.as_deref(),
            md.language.as_deref(),
            md.description.as_deref(),
        )
        .await
    {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(error = %e, "upload book insert failed");
            return Err(internal_error());
        }
    };
    if let Err(e) = link_metadata(&mut tx, book.id, md).await {
        tracing::warn!(error = %e, "upload metadata link failed");
        return Err(internal_error());
    }
    let file = match tx
        .insert_file(
            book.id,
            coll.id,
            rel,
            norm,
            validated.format.as_str(),
            meta.len as i64,
            meta.mtime_ns as i64,
            &validated.fingerprint,
            Some(&validated.content_hash),
        )
        .await
    {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!(error = %e, "upload file insert failed");
            return Err(internal_error());
        }
    };
    if let Some(cover) = &validated.cover {
        let _ = store_cover(&mut tx, data_dir, book.id, file.id, cover).await;
    }
    let emits = [
        ("book.created", format!("{{\"book_id\":{}}}", book.id)),
        (
            "file.added",
            format!("{{\"file_id\":{},\"book_id\":{}}}", file.id, book.id),
        ),
    ];
    for (topic, payload) in emits {
        if let Err(e) = tx.outbox_emit(topic, &payload).await {
            tracing::warn!(error = %e, "upload outbox failed");
            return Err(internal_error());
        }
    }
    if let Err(e) = tx.commit().await {
        tracing::warn!(error = %e, "upload tx commit failed");
        return Err(internal_error());
    }
    Ok(ImportOutcome {
        book_uuid: book.uuid,
        file_id: file.id,
        deduplicated: false,
    })
}

async fn link_metadata(
    tx: &mut lgl_storage::Tx<'_>,
    book_id: i64,
    md: &RawMetadata,
) -> Result<(), lgl_storage::StorageError> {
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

async fn store_cover(
    tx: &mut lgl_storage::Tx<'_>,
    data_dir: &Path,
    book_id: i64,
    file_id: i64,
    cover: &lgl_formats::Cover,
) {
    let hex = blake3::hash(&cover.bytes).to_hex().to_string();
    let name = format!("{hex}.png");
    let cache_dir = data_dir.join("cache");
    if std::fs::create_dir_all(&cache_dir).is_err() {
        return;
    }
    if std::fs::write(cache_dir.join(&name), &cover.bytes).is_err() {
        return;
    }
    let _ = tx
        .upsert_asset(book_id, "cover", "orig", &name, Some(file_id))
        .await;
}

fn stem_of_file(rel: &str) -> &str {
    let base = rel.rsplit('/').next().unwrap_or(rel);
    match base.rfind('.') {
        Some(i) => &base[..i],
        None => base,
    }
}

/// Audit log (ids + hashes only; never secrets/paths/contents).
fn audit(
    actor: &ImportActor,
    coll: &lgl_storage::CollectionRow,
    validated: &ValidatedUpload,
    book_uuid: &str,
    file_id: i64,
    deduplicated: bool,
) {
    tracing::info!(
        user_id = actor.user_id.unwrap_or(0),
        collection = %coll.name,
        content_hash = %validated.content_hash,
        size_bytes = validated.size,
        book_uuid = %book_uuid,
        file_id,
        deduplicated,
        source = if actor.user_id.is_some() { "upload" } else { "watched" },
        "upload imported"
    );
}
