//! Merge-suggestion queue (`/api/v1/suggestions`, plan §12 item 4).
//!
//! Suggest-only: generation (`suggest_merges` job) only persists
//! groups — nothing auto-applies. Accept merges through the shared
//! [`crate::merge_exec::run_merge`], dismiss tombstones the group.
//! Visibility is strict (every member must be visible, mirroring
//! the exact-duplicate listing): an invisible group is the identical
//! 404 as a nonexistent one, never a 403 oracle.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::books::book_file_name;
use crate::dto_books::{AuthorRef, BookListQuery};
use crate::dto_suggestions::{
    AcceptSuggestionRequest, SuggestionBookDto, SuggestionDto, SuggestionRefreshResponse,
    SuggestionsResponse,
};
use crate::errors::{
    internal_error, json_body, not_editable_response, not_found_response, problem,
};
use crate::session::{authenticated_page, authenticated_writer, authenticated_writer_db, db_ref};
use crate::state::AppState;

fn suggestion_dto(group: lgl_storage::SuggestionGroup) -> SuggestionDto {
    let books: Vec<SuggestionBookDto> = group
        .books
        .into_iter()
        .map(|b| SuggestionBookDto {
            book_uuid: b.uuid,
            title: b.title,
            authors: b.authors.into_iter().map(AuthorRef::from).collect(),
            file_name: book_file_name(b.first_file_rel_path_raw.as_deref()),
        })
        .collect();
    SuggestionDto {
        id: group.suggestion.id,
        reason: group.suggestion.reason,
        score: group.suggestion.score,
        detail: group.suggestion.detail,
        created_at: group.suggestion.created_at,
        books,
    }
}

fn parse_id(raw: &str) -> Option<i64> {
    let id: i64 = raw.parse().ok()?;
    if id > 0 { Some(id) } else { None }
}

#[utoipa::path(
    get,
    path = "/api/v1/suggestions",
    tag = "books",
    description = "Pending merge-suggestion groups the caller may see. Suggest-only: nothing auto-applies. Filtered like search, strictly: a group is listed only when *every* member book is visible to the caller (>=1 present file in a readable collection; hidden excluded), so a cross-collection group hides entirely and an invisible member never leaks. Pagination is limit/offset over groups; `total` is the post-filter group count. Order is score descending (identifier matches first), then group key.",
    params(("limit" = Option<i64>, Query, description = "Group page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Group page offset (default 0)")),
    responses(
        (status = 200, description = "Suggestions with post-filter total", body = SuggestionsResponse),
        (status = 400, description = "Invalid pagination parameters", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn list_suggestions(
    State(state): State<AppState>,
    headers: HeaderMap,
    query: Result<Query<BookListQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let (ctx, db, (limit, offset)) = match authenticated_page(
        &state,
        &headers,
        query,
        "suggestions pagination rejected",
        "invalid pagination parameters",
    )
    .await
    {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let (groups, total) = match db
        .list_visible_suggestions(ctx.user_id, ctx.is_admin(), limit, offset)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "suggestions list failed");
            return internal_error();
        }
    };
    let items: Vec<SuggestionDto> = groups.into_iter().map(suggestion_dto).collect();
    Json(SuggestionsResponse {
        items,
        total,
        limit,
        offset,
    })
    .into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/suggestions/refresh",
    tag = "books",
    description = "Enqueue a `suggest_merges` generation job (idempotent per the global key: re-enqueueing a pending generation returns the SAME job, never a duplicate) and answer 202. The server background worker (5s poll) executes it; callers poll the list. Generation is suggest-only: it persists groups, never merges.",
    responses(
        (status = 202, description = "Generation enqueued (new or existing job)", body = SuggestionRefreshResponse),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn refresh_suggestions(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let (ctx, db) = match authenticated_writer_db(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let key = lgl_jobs::idempotency_key(lgl_jobs::JobKind::SuggestMerges, "global");
    match db
        .enqueue_job("suggest_merges", &key, "{}", 0, 3, 0, Some(ctx.user_id))
        .await
    {
        Ok(job) => (
            StatusCode::ACCEPTED,
            Json(SuggestionRefreshResponse {
                id: job.id,
                state: job.state,
            }),
        )
            .into_response(),
        Err(e) => {
            tracing::warn!(error = %e, "suggestion refresh enqueue failed");
            internal_error()
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/suggestions/{id}/accept",
    tag = "books",
    description = "Accept a suggestion by merging a member subset through the exact `POST /api/v1/books/merge` path (same validation, conflict rules, provenance, and `book.merged` audit; hidden books are never resurrected). Body fields are optional: absent/empty `book_uuids` means all members in listed order, absent `into` means the first listed book survives. A given `book_uuids` must be a subset of the suggestion's members (else 400, generic) so accept can never merge outside the suggestion. On success the suggestion row is deleted. An invisible/dismissed/nonexistent suggestion id is the identical 404 `not_found` (never 403); a visible suggestion the caller cannot write is the merge gate's generic 422 `not_editable` with the suggestion kept.",
    params(("id" = String, Path, description = "Suggestion id")),
    request_body = AcceptSuggestionRequest,
    responses(
        (status = 200, description = "Merged; survivor uuid + absorbed uuids", body = crate::dto_edit::MergeResponse),
        (status = 400, description = "Subset outside the suggestion, or merge input invalid", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Suggestion is invisible or nonexistent", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "A member book is not mergeable (not writable or locks corrupt); the suggestion is kept", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn accept_suggestion(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw_id): Path<String>,
    body: Result<Json<AcceptSuggestionRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_writer(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let req = match json_body(body, "accept body rejected") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(id) = parse_id(&raw_id) else {
        return not_found_response();
    };
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    let group = match db
        .get_visible_suggestion(ctx.user_id, ctx.is_admin(), id)
        .await
    {
        Ok(Some(g)) => g,
        Ok(None) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "suggestion lookup failed");
            return internal_error();
        }
    };
    let member_uuids: Vec<String> = group.books.iter().map(|b| b.uuid.clone()).collect();
    let uuids: Vec<String> = match req.book_uuids {
        None => member_uuids.clone(),
        Some(ref subset) if subset.is_empty() => member_uuids.clone(),
        Some(subset) => {
            // Subset gate: a non-member uuid is a caller error (400,
            // generic — it names no uuid, so it leaks nothing beyond
            // what the caller already sees).
            if subset.iter().any(|u| !member_uuids.contains(u)) {
                return problem(
                    StatusCode::BAD_REQUEST,
                    "invalid_input",
                    "book_uuids must be a subset of the suggestion members",
                );
            }
            subset
        }
    };
    match crate::merge_exec::run_merge(db, ctx.user_id, ctx.is_admin(), &uuids, req.into.as_deref())
        .await
    {
        Ok(result) => {
            if let Err(e) = db.delete_suggestion(id).await {
                tracing::warn!(error = %e, "suggestion delete failed");
                return internal_error();
            }
            Json(result).into_response()
        }
        Err(resp) => resp,
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/suggestions/{id}/dismiss",
    tag = "books",
    description = "Dismiss a suggestion (tombstone: the row stays as `dismissed` so a later generation never resurrects it; the queue hides it). Requires write on *every* collection holding any file of *any* member (same write check as merge — a read-only caller cannot globally hide a suggestion from writers). An invisible/dismissed/nonexistent suggestion id is the identical 404 `not_found`; a visible-but-not-writable suggestion is the generic 422 `not_editable`. A repeat dismiss is 404 (the group is no longer pending). Success is 204 with an empty body.",
    params(("id" = String, Path, description = "Suggestion id")),
    responses(
        (status = 204, description = "Dismissed"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Suggestion is invisible or nonexistent", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "A member collection is not writable by the caller", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn dismiss_suggestion(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw_id): Path<String>,
) -> Response {
    let (ctx, db) = match authenticated_writer_db(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(id) = parse_id(&raw_id) else {
        return not_found_response();
    };
    let group = match db
        .get_visible_suggestion(ctx.user_id, ctx.is_admin(), id)
        .await
    {
        Ok(Some(g)) => g,
        Ok(None) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "suggestion lookup failed");
            return internal_error();
        }
    };
    // Same write check as merge (write on every affected collection).
    let member_ids: Vec<i64> = group.books.iter().map(|b| b.id).collect();
    let mut affected: Vec<i64> = Vec::new();
    for book_id in &member_ids {
        match db.list_book_files(*book_id).await {
            Ok(files) => {
                for f in &files {
                    if !affected.contains(&f.collection_id) {
                        affected.push(f.collection_id);
                    }
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "dismiss file list failed");
                return internal_error();
            }
        }
    }
    match db
        .all_collections_writable(ctx.user_id, ctx.is_admin(), &affected)
        .await
    {
        Ok(true) => {}
        Ok(false) => return not_editable_response(),
        Err(e) => {
            tracing::warn!(error = %e, "dismiss write check failed");
            return internal_error();
        }
    }
    match db.dismiss_suggestion(id).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "suggestion dismiss failed");
            internal_error()
        }
    }
}
