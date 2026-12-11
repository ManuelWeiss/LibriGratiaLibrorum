//! Book split (`POST /api/v1/books/{uuid}/split`).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_edit::{SplitRequest, SplitResponse};
use crate::errors::{
    db_unavailable, internal_error, not_editable_response, problem, require_write_scope,
};
use crate::session::authenticated_user;
use crate::state::AppState;

#[utoipa::path(
    post,
    path = "/api/v1/books/{uuid}/split",
    tag = "books",
    description = "Split `file_ids` off a book into a new book (plan section 11). Every id must name a `present` file of the source and at least one `present` file must remain on the source (missing files are never split and stay on the source). The new book copies the source metadata (title, authors, tags, identifiers, locked fields, custom field values); title stays identical (provenance via `provenance_json.split_from_uuid`, not by renaming). Requires write on *every* collection holding any file (present or missing) of the source; any invisible/nonexistent/hidden source, unknown/foreign/missing file id, or missing write rejects the whole split 422 `not_editable` (generic detail, never names the failing id) with zero writes. Per-user state rule (the exact rule): the whole `user_book_state` row (status + rating + progress) moves to the new book only when its `progress_json` names a moving file — top-level `file_id` (integer) or `file_uuid` (string); rows with no file reference, an unparsable blob, or a reference to a non-moving file stay on the source (never move ambiguous progress). Shelves do *not* move: the shelved book is the source (the book the user interacted with). Assets whose source file moves are transferred; the rest stay. The split + one outbox audit event (`book.split`) commit atomically. Idempotency: there is no idempotency key; a repeated identical request finds the files already off the source and returns the same generic 422 with zero additional writes (safe to retry — it creates no duplicate book), so clients detect a completed split by reading the new book. An empty `file_ids` list is 400.",
    params(("uuid" = String, Path, description = "Book uuid")),
    request_body = SplitRequest,
    responses(
        (status = 200, description = "Split; new book uuid returned", body = SplitResponse),
        (status = 400, description = "Empty file list", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Source not splittable (invisible/nonexistent/hidden, unknown/foreign/missing file, none remaining, or a collection is not writable) — whole split rejected, zero writes", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn split_book(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
    body: Result<Json<SplitRequest>, axum::extract::rejection::JsonRejection>,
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
            tracing::warn!(error = %e, "split body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    if req.file_ids.is_empty() {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "file_ids must contain at least 1 entry",
        );
    }
    // De-duplicate, preserving first-seen order.
    let mut seen = std::collections::HashSet::new();
    let mut file_ids: Vec<i64> = Vec::new();
    for id in req.file_ids {
        if seen.insert(id) {
            file_ids.push(id);
        }
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let detail = match db
        .visible_book_detail(ctx.user_id, ctx.is_admin(), &uuid)
        .await
    {
        Ok(Some(d)) => d,
        Ok(None) => return not_editable_response(),
        Err(e) => {
            tracing::warn!(error = %e, "split visibility check failed");
            return internal_error();
        }
    };
    let raw = match db.get_book_by_uuid(&uuid).await {
        Ok(r) => r,
        Err(_) => return not_editable_response(),
    };
    let files = match db.list_book_files(raw.id).await {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!(error = %e, "split file list failed");
            return internal_error();
        }
    };
    let present: Vec<&lgl_storage::BookFileRow> =
        files.iter().filter(|f| f.status == "present").collect();
    for id in &file_ids {
        if !present.iter().any(|f| f.id == *id) {
            return not_editable_response();
        }
    }
    if present.len() - file_ids.len() < 1 {
        return not_editable_response();
    }
    // Write on *every* collection holding any file of the source.
    let mut affected: Vec<i64> = Vec::new();
    for f in &files {
        if !affected.contains(&f.collection_id) {
            affected.push(f.collection_id);
        }
    }
    match db
        .all_collections_writable(ctx.user_id, ctx.is_admin(), &affected)
        .await
    {
        Ok(true) => {}
        Ok(false) => return not_editable_response(),
        Err(e) => {
            tracing::warn!(error = %e, "split write check failed");
            return internal_error();
        }
    }
    let mut tx = match db.transaction().await {
        Ok(tx) => tx,
        Err(e) => {
            tracing::warn!(error = %e, "split transaction failed");
            return internal_error();
        }
    };
    let new_id = match tx.split_book(detail.id, &file_ids).await {
        Ok(id) => id,
        Err(lgl_storage::StorageError::InvalidInput(_)) => return not_editable_response(),
        Err(e) => {
            tracing::warn!(error = %e, "split failed");
            return internal_error();
        }
    };
    let new_uuid = match tx.get_book(new_id).await {
        Ok(b) => b.uuid,
        Err(e) => {
            tracing::warn!(error = %e, "split new-book read failed");
            return internal_error();
        }
    };
    let payload = serde_json::json!({
        "source_uuid": uuid,
        "new_book_uuid": new_uuid,
        "file_ids": file_ids,
        "by_user_id": ctx.user_id,
    })
    .to_string();
    if let Err(e) = tx.outbox_emit("book.split", &payload).await {
        tracing::warn!(error = %e, "split audit failed");
        return internal_error();
    }
    if let Err(e) = tx.commit().await {
        tracing::warn!(error = %e, "split commit failed");
        return internal_error();
    }
    Json(SplitResponse {
        source_uuid: uuid,
        new_book_uuid: new_uuid,
        file_ids,
    })
    .into_response()
}
