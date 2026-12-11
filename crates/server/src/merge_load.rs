//! Merge input loading: visibility + files + relations + locks.

use axum::response::Response;

use crate::errors::{internal_error, locked_field_response, not_editable_response};

/// One merge input book, fully loaded for conflict resolution.
pub(crate) struct MergeCandidate {
    pub(crate) detail: lgl_storage::VisibleBookRow,
    pub(crate) raw: lgl_storage::BookRow,
    pub(crate) authors: Vec<String>,
    pub(crate) tags: Vec<String>,
    pub(crate) identifiers: Vec<(String, String)>,
    pub(crate) locked: std::collections::HashSet<String>,
}

pub(crate) async fn load_candidates(
    db: &lgl_storage::Db,
    user_id: i64,
    is_admin: bool,
    uuids: &[String],
) -> Result<Vec<MergeCandidate>, Response> {
    // Phase 1: visibility for every book (never names the failing uuid).
    let mut cands: Vec<MergeCandidate> = Vec::with_capacity(uuids.len());
    let mut affected_collections: Vec<i64> = Vec::new();
    for uuid in uuids {
        let detail = match db.visible_book_detail(user_id, is_admin, uuid).await {
            Ok(Some(d)) => d,
            Ok(None) => return Err(not_editable_response()),
            Err(e) => {
                tracing::warn!(error = %e, "merge visibility check failed");
                return Err(internal_error());
            }
        };
        let raw = match db.get_book_by_uuid(uuid).await {
            Ok(r) => r,
            Err(_) => return Err(not_editable_response()),
        };
        let files = match db.list_book_files(raw.id).await {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(error = %e, "merge file list failed");
                return Err(internal_error());
            }
        };
        for f in &files {
            if !affected_collections.contains(&f.collection_id) {
                affected_collections.push(f.collection_id);
            }
        }
        let authors = match db.book_author_names(raw.id).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "merge authors failed");
                return Err(internal_error());
            }
        };
        let tags = match db.book_tag_names(raw.id).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "merge tags failed");
                return Err(internal_error());
            }
        };
        let pairs = match db.book_identifiers(raw.id).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "merge identifiers failed");
                return Err(internal_error());
            }
        };
        cands.push(MergeCandidate {
            detail,
            raw,
            authors,
            tags,
            identifiers: pairs,
            locked: std::collections::HashSet::new(),
        });
    }
    // Phase 1 (continued): write on *every* affected collection.
    match db
        .all_collections_writable(user_id, is_admin, &affected_collections)
        .await
    {
        Ok(true) => {}
        Ok(false) => return Err(not_editable_response()),
        Err(e) => {
            tracing::warn!(error = %e, "merge write check failed");
            return Err(internal_error());
        }
    }
    // Phase 2: locked-field sets (corrupt shapes fail closed, like edits).
    for cand in &mut cands {
        match lgl_calibre::locked_field_names(&cand.raw.metadata_locked_json) {
            Ok(set) => cand.locked = set,
            Err(e) => {
                tracing::warn!(error = %e, book_id = cand.raw.id, "unreadable metadata lock; merge refused");
                return Err(locked_field_response());
            }
        }
    }
    Ok(cands)
}
