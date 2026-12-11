//! Book merge (`POST /api/v1/books/merge`).

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_edit::{MergeRequest, MergeResponse};
use crate::errors::{db_unavailable, internal_error, problem, require_write_scope};
use crate::merge_load::load_candidates;
use crate::merge_relations::resolve_relations;
use crate::merge_resolve::resolve_scalars;
use crate::session::authenticated_user;
use crate::state::AppState;

/// Hard cap for `POST /api/v1/books/merge` (plan section 11: at most 20
/// books per merge; larger requests are 400 `invalid_input`).
const MAX_MERGE_BOOKS: usize = 20;

#[utoipa::path(
    post,
    path = "/api/v1/books/merge",
    tag = "books",
    description = "Merge 2–20 books into one survivor (plan section 11). The survivor is `into` when given (it must be listed), otherwise the first listed uuid. This is 200 with the survivor uuid in the body (not 204: 204 cannot carry the survivor or the merged-from list, and the caller needs both without an extra read). Requires write on *every* collection holding any file (present or missing) of *any* merged book (stricter than the single-edit >=1-collection rule); any invisible/nonexistent/hidden book or missing write rejects the whole merge 422 `not_editable` (generic detail, never names the failing uuid — no existence oracle) with zero writes. Metadata conflict rule per field: Calibre-locked wins (locked holders compete first), else the most-recently-updated book wins (ties: the survivor, then earliest listed); an empty value never beats a non-empty one. Title+title_sort and series+series_index resolve as pairs (title_sort is recomputed from the winning title). Authors/tags/identifiers are unioned when no holder locks them (identifiers union by scheme, most-recent value per scheme); a locked relation is authoritative — the most-recent locked holder's list/map wins outright. The survivor's locked fields become the union of all merged books' locked fields. Per-user ratings/progress: the whole `user_book_state` row of the most-recently-updated state per user wins (ties: the survivor). Shelves are unioned; every file (present and missing) joins the survivor; custom field values are copied; a survivor asset wins over a loser asset with the same (kind, variant). Losers are soft-hidden (not deleted) and provenance is recorded in `books.provenance_json`: the survivor accumulates `merged_from` loser uuids, each loser is stamped `merged_into_uuid`. The merge + one outbox audit event (`book.merged`) commit atomically. Idempotency: there is no idempotency key; a repeated identical request finds the losers hidden and returns the same generic 422 with zero additional writes (safe to retry — it rewrites nothing), so clients detect a completed merge by reading the survivor. Max 20 book uuids (else 400); fewer than 2 distinct books is 400.",
    request_body = MergeRequest,
    responses(
        (status = 200, description = "Merged; survivor uuid + absorbed uuids", body = MergeResponse),
        (status = 400, description = "Empty/oversized batch or `into` not listed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "A listed book is not mergeable (invisible/nonexistent/hidden or a collection is not writable), or a book's locks are corrupt (whole merge rejected, zero writes)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn merge_books(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<MergeRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_write_scope(&ctx) {
        return resp;
    }
    let Json(req) = match body {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "merge body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    if req.book_uuids.is_empty() || req.book_uuids.len() > MAX_MERGE_BOOKS {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "book_uuids must contain between 1 and 20 entries",
        );
    }
    if req.book_uuids.iter().any(|u| u.trim().is_empty()) {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "book_uuids must all be non-empty",
        );
    }
    if let Some(into) = &req.into
        && into.trim().is_empty()
    {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "into must be non-empty when given",
        );
    }
    // De-duplicate, preserving first-seen order.
    let mut seen = std::collections::HashSet::new();
    let mut uuids: Vec<String> = Vec::new();
    for u in &req.book_uuids {
        if seen.insert(u.clone()) {
            uuids.push(u.clone());
        }
    }
    if uuids.len() < 2 {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "merging needs at least 2 distinct books",
        );
    }
    let survivor_uuid = match &req.into {
        Some(into) if !uuids.contains(into) => {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "into must be one of book_uuids",
            );
        }
        Some(into) => into.clone(),
        None => uuids[0].clone(),
    };
    let survivor_idx = uuids
        .iter()
        .position(|u| u == &survivor_uuid)
        .expect("survivor is listed");
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    // Phase 1-2: visibility, write check and locked sets (see `load_candidates`).
    let cands = match load_candidates(db, ctx.user_id, ctx.is_admin(), &uuids).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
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
            return internal_error();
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
        for (user_id, state) in by_user {
            if state.book_id != cands[survivor_idx].raw.id {
                winners.push((user_id, state.book_id));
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
            return internal_error();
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
        return internal_error();
    }
    let payload = serde_json::json!({
        "survivor_uuid": survivor_uuid,
        "merged_from": loser_uuids,
        "by_user_id": ctx.user_id,
    })
    .to_string();
    if let Err(e) = tx.outbox_emit("book.merged", &payload).await {
        tracing::warn!(error = %e, "merge audit failed");
        return internal_error();
    }
    if let Err(e) = tx.commit().await {
        tracing::warn!(error = %e, "merge commit failed");
        return internal_error();
    }
    Json(MergeResponse {
        survivor_uuid,
        merged_from: loser_uuids,
    })
    .into_response()
}
