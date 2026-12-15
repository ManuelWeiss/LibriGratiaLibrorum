//! Book merge (`POST /api/v1/books/merge`).
//!
//! Thin handler: authenticate + parse + delegate to
//! [`crate::merge_exec::run_merge`] (shared with the suggestion
//! accept, so both validate and execute identically).

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_edit::{MergeRequest, MergeResponse};
use crate::errors::json_body;
use crate::session::{authenticated_writer, db_ref};
use crate::state::AppState;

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
    let ctx = match authenticated_writer(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let req = match json_body(body, "merge body rejected") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    match crate::merge_exec::run_merge(
        db,
        ctx.user_id,
        ctx.is_admin(),
        &req.book_uuids,
        req.into.as_deref(),
    )
    .await
    {
        Ok(result) => Json(result).into_response(),
        Err(resp) => resp,
    }
}
