//! Shared merge execution (the `POST /books/merge` handler and the
//! suggestion accept both run this): validation + conflict
//! resolution + the atomic `merge_books` transaction + the
//! `book.merged` outbox audit. One call path means an accept can
//! never bypass the merge gate (write on *every* affected
//! collection, hidden books stay hidden, delta-link/provenance as
//! today).

use axum::http::StatusCode;
use axum::response::Response;

use crate::dto_edit::MergeResponse;
use crate::errors::{internal_error, problem};
use crate::merge_load::load_candidates;
use crate::merge_relations::resolve_relations;
use crate::merge_resolve::resolve_scalars;

/// Hard cap for merges (plan section 11: at most 20 books; larger
/// requests are 400 `invalid_input`).
pub(crate) const MAX_MERGE_BOOKS: usize = 20;

/// Validate + execute one merge. `book_uuids`/`into` are the raw
/// caller values (de-duplication, survivor resolution, and every
/// check happen here so both callers validate identically). On
/// success the losers are hidden and provenance is recorded; on any
/// failure the `Err(Response)` is returned verbatim (400/422/500)
/// with zero writes. Never resurrects a hidden book: `load_candidates`
/// only accepts visible (non-hidden) books.
pub(crate) async fn run_merge(
    db: &lgl_storage::Db,
    user_id: i64,
    is_admin: bool,
    book_uuids: &[String],
    into: Option<&str>,
) -> Result<MergeResponse, Response> {
    if book_uuids.is_empty() || book_uuids.len() > MAX_MERGE_BOOKS {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "book_uuids must contain between 1 and 20 entries",
        ));
    }
    if book_uuids.iter().any(|u| u.trim().is_empty()) {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "book_uuids must all be non-empty",
        ));
    }
    if let Some(into) = into
        && into.trim().is_empty()
    {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "into must be non-empty when given",
        ));
    }
    // De-duplicate, preserving first-seen order.
    let mut seen = std::collections::HashSet::new();
    let mut uuids: Vec<String> = Vec::new();
    for u in book_uuids {
        if seen.insert(u.clone()) {
            uuids.push(u.clone());
        }
    }
    if uuids.len() < 2 {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "merging needs at least 2 distinct books",
        ));
    }
    let survivor_uuid = match into {
        Some(into) if !uuids.iter().any(|u| u == into) => {
            return Err(problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "into must be one of book_uuids",
            ));
        }
        Some(into) => into.to_string(),
        None => uuids[0].clone(),
    };
    let survivor_idx = uuids
        .iter()
        .position(|u| u == &survivor_uuid)
        .expect("survivor is listed");
    // Phase 1-2: visibility, write check and locked sets (see `load_candidates`).
    let cands = load_candidates(db, user_id, is_admin, &uuids).await?;
    // Phase 3: per-field conflict resolution (locked-then-most-recent).
    let scalars = resolve_scalars(&cands, survivor_idx);
    let rel = resolve_relations(&cands, survivor_idx);
    let authors = rel.authors;
    let tags = rel.tags;
    let identifiers = rel.identifiers;
    let locked_json = rel.locked_json;
    let title = scalars.title;
    let title_sort = scalars.title_sort;
    let series = scalars.series;
    let series_index = scalars.series_index;
    let publisher = scalars.publisher;
    let pubdate = scalars.pubdate;
    let language = scalars.language;
    let description = scalars.description;
    let source_rating = scalars.source_rating;
    // Per-user state: most-recent row per user wins (ties: survivor).
    let book_ids: Vec<i64> = cands.iter().map(|c| c.raw.id).collect();
    let states = match db.list_user_book_states(&book_ids).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "merge state read failed");
            return Err(internal_error());
        }
    };
    let mut winners: Vec<(i64, i64)> = Vec::new();
    {
        let mut by_user: std::collections::HashMap<i64, lgl_storage::UserBookStateRow> =
            std::collections::HashMap::new();
        for state in states {
            match by_user.get(&state.user_id) {
                None => {
                    by_user.insert(state.user_id, state);
                }
                Some(current) => {
                    let better = state.updated_at > current.updated_at
                        || (state.updated_at == current.updated_at
                            && state.book_id == cands[survivor_idx].raw.id
                            && current.book_id != cands[survivor_idx].raw.id);
                    if better {
                        by_user.insert(state.user_id, state);
                    }
                }
            }
        }
        for (uid, state) in by_user {
            if state.book_id != cands[survivor_idx].raw.id {
                winners.push((uid, state.book_id));
            }
        }
    }
    let loser_ids: Vec<i64> = cands
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != survivor_idx)
        .map(|(_, c)| c.raw.id)
        .collect();
    let loser_uuids: Vec<String> = uuids
        .iter()
        .filter(|u| *u != &survivor_uuid)
        .cloned()
        .collect();
    let resolved = lgl_storage::MergeResolved {
        title,
        title_sort,
        series,
        series_index,
        publisher,
        pubdate,
        language,
        description,
        source_rating,
        authors,
        tags,
        identifiers,
        locked_json,
    };
    let mut tx = match db.transaction().await {
        Ok(tx) => tx,
        Err(e) => {
            tracing::warn!(error = %e, "merge transaction failed");
            return Err(internal_error());
        }
    };
    if let Err(e) = tx
        .merge_books(
            cands[survivor_idx].raw.id,
            &loser_ids,
            &loser_uuids,
            &resolved,
            &winners,
        )
        .await
    {
        tracing::warn!(error = %e, "merge failed");
        return Err(internal_error());
    }
    let payload = serde_json::json!({
        "survivor_uuid": survivor_uuid,
        "merged_from": loser_uuids,
        "by_user_id": user_id,
    })
    .to_string();
    if let Err(e) = tx.outbox_emit("book.merged", &payload).await {
        tracing::warn!(error = %e, "merge audit failed");
        return Err(internal_error());
    }
    if let Err(e) = tx.commit().await {
        tracing::warn!(error = %e, "merge commit failed");
        return Err(internal_error());
    }
    Ok(MergeResponse {
        survivor_uuid,
        merged_from: loser_uuids,
    })
}
