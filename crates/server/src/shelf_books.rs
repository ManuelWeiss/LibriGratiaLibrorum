//! Shelf membership: add (single + batch) / remove.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_shelves::{ShelfBookRequest, ShelfBooksBatchRequest};
use crate::errors::{
    db_unavailable, internal_error, not_addable_response, not_found_response, problem,
    require_write_scope,
};
use crate::session::authenticated_user;
use crate::state::AppState;

/// Hard cap for `POST /api/v1/shelves/{uuid}/books/batch` (same policy
/// as bulk-edit; larger batches are 400 `invalid_input`).
const MAX_SHELF_BATCH: usize = 100;

#[utoipa::path(
    post,
    path = "/api/v1/shelves/{uuid}/books",
    tag = "shelves",
    description = "Add a visible book to an owned shelf (idempotent). A foreign shelf, a nonexistent shelf, an invisible book, and a nonexistent book are all the identical 404, so this endpoint is not an existence oracle.",
    params(("uuid" = String, Path, description = "Shelf uuid")),
    request_body = ShelfBookRequest,
    responses(
        (status = 204, description = "Book added to shelf"),
        (status = 400, description = "Invalid request body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Shelf/book not found or not accessible (identical either way)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn add_shelf_book(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
    body: Result<Json<ShelfBookRequest>, axum::extract::rejection::JsonRejection>,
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
            tracing::warn!(error = %e, "shelf add-book body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    let book_uuid = req.book_uuid.trim();
    if book_uuid.is_empty() {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "book_uuid is required",
        );
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    match db
        .add_book_to_shelf(ctx.user_id, ctx.is_admin(), &uuid, book_uuid)
        .await
    {
        Ok(lgl_storage::ShelfBookAdd::Added) => StatusCode::NO_CONTENT.into_response(),
        Ok(_) => not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "shelf add-book failed");
            internal_error()
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/shelves/{uuid}/books/batch",
    tag = "shelves",
    description = "Add several visible books to an owned shelf in one action (idempotent: already-present books are no-ops). All-or-nothing: a foreign/nonexistent shelf is the identical 404 as the single-add endpoint, while any invisible/nonexistent/hidden book in the batch rejects the whole request 422 `not_addable` (generic detail, never naming the failing uuid — same semantics as bulk-edit) with zero writes. Max batch size is 100 uuids (else 400 `invalid_input`); uuids are de-duplicated.",
    params(("uuid" = String, Path, description = "Shelf uuid")),
    request_body = ShelfBooksBatchRequest,
    responses(
        (status = 204, description = "All books added to shelf"),
        (status = 400, description = "Empty/oversized batch or invalid request body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Shelf not found or not owned (identical either way)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "A listed book is not visible to the caller (whole batch rejected, zero writes)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn add_shelf_books_batch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
    body: Result<Json<ShelfBooksBatchRequest>, axum::extract::rejection::JsonRejection>,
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
            tracing::warn!(error = %e, "shelf batch-add body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    if req.book_uuids.is_empty() || req.book_uuids.len() > MAX_SHELF_BATCH {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "book_uuids must contain between 1 and 100 entries",
        );
    }
    if req.book_uuids.iter().any(|u| u.trim().is_empty()) {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "book_uuids must all be non-empty",
        );
    }
    // De-duplicate trimmed uuids, preserving first-seen order.
    let mut seen = std::collections::HashSet::new();
    let mut book_uuids: Vec<String> = Vec::new();
    for u in &req.book_uuids {
        let trimmed = u.trim().to_string();
        if seen.insert(trimmed.clone()) {
            book_uuids.push(trimmed);
        }
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    match db
        .add_books_to_shelf(ctx.user_id, ctx.is_admin(), &uuid, &book_uuids)
        .await
    {
        Ok(lgl_storage::ShelfBookAdd::Added) => StatusCode::NO_CONTENT.into_response(),
        Ok(lgl_storage::ShelfBookAdd::ShelfNotFound) => not_found_response(),
        Ok(lgl_storage::ShelfBookAdd::BookNotVisible) => not_addable_response(),
        Err(e) => {
            tracing::warn!(error = %e, "shelf batch-add failed");
            internal_error()
        }
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/shelves/{uuid}/books/{book_uuid}",
    tag = "shelves",
    description = "Remove a book from an owned shelf. Idempotent and oracle-free: a foreign/nonexistent shelf is 404, but removing a book that is not on the shelf (or does not exist) is still 204, so removal cannot probe invisible books.",
    params(("uuid" = String, Path, description = "Shelf uuid"), ("book_uuid" = String, Path, description = "Book uuid")),
    responses(
        (status = 204, description = "Book removed (or already absent)"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Shelf not found or not owned (identical either way)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn remove_shelf_book(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((uuid, book_uuid)): Path<(String, String)>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_write_scope(&ctx) {
        return resp;
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    match db
        .remove_book_from_shelf(ctx.user_id, &uuid, &book_uuid)
        .await
    {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "shelf remove-book failed");
            internal_error()
        }
    }
}
