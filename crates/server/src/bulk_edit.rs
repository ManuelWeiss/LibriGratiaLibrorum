//! Bulk metadata edit (`POST /api/v1/books/bulk-edit`).

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_edit::{BulkEditRequest, BulkEditResponse};
use crate::edit_model::{MergedBook, merged_patch};
use crate::edit_validate::{load_for_edit, locked_check, patched_field_names, validate_patch};
use crate::errors::{
    db_unavailable, internal_error, not_editable_response, problem, require_write_scope,
};
use crate::session::authenticated_user;
use crate::state::AppState;

/// Hard cap for `POST /api/v1/books/bulk-edit` (documented in the API
/// description; larger batches are 400 `invalid_input`).
const MAX_BULK_EDIT: usize = 100;

#[utoipa::path(
    post,
    path = "/api/v1/books/bulk-edit",
    tag = "books",
    description = "Apply one metadata patch (scalars + relations: authors/tags/identifiers) to many books. Per-object checks: every listed book must be visible and writable by the caller. Default all-or-nothing: if any book is not editable (invisible, nonexistent, hidden, or not writable) the whole batch is rejected 422 `not_editable` with no partial writes, and the response never identifies which uuid failed. A patched Calibre-locked field on any book likewise rejects the whole batch 422 `locked_field`. Max batch size is 100 uuids (else 400). All edits plus one outbox audit event commit atomically.",
    request_body = BulkEditRequest,
    responses(
        (status = 200, description = "All books updated", body = BulkEditResponse),
        (status = 400, description = "Empty/oversized batch or invalid patch", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "A listed book is not editable, or a patched field is locked (whole batch rejected)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn bulk_edit_book(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<BulkEditRequest>, axum::extract::rejection::JsonRejection>,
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
            tracing::warn!(error = %e, "bulk-edit body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    if req.uuids.is_empty() || req.uuids.len() > MAX_BULK_EDIT {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "uuids must contain between 1 and 100 entries",
        );
    }
    if req.uuids.iter().any(|u| u.trim().is_empty()) {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "uuids must all be non-empty",
        );
    }
    if let Err(resp) = validate_patch(&req.patch) {
        return resp;
    }
    // De-duplicate, preserving first-seen order.
    let mut seen = std::collections::HashSet::new();
    let mut uuids: Vec<String> = Vec::new();
    for u in &req.uuids {
        if seen.insert(u.clone()) {
            uuids.push(u.clone());
        }
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    // Phase 1: visibility + write for every book, before any locked
    // check (locked status of an invisible book must never leak).
    let mut loaded: Vec<(lgl_storage::VisibleBookRow, lgl_storage::BookRow)> = Vec::new();
    for uuid in &uuids {
        let entry = match load_for_edit(db, ctx.user_id, ctx.is_admin(), uuid).await {
            Ok(v) => v,
            Err(resp) => return resp,
        };
        match entry {
            Some((detail, raw, true)) => loaded.push((detail, raw)),
            _ => return not_editable_response(),
        }
    }
    // Phase 2: locked fields for every book.
    for (_detail, raw) in &loaded {
        if let Err(resp) = locked_check(&req.patch, raw) {
            return resp;
        }
    }
    let merged: Vec<MergedBook> = loaded
        .iter()
        .map(|(detail, raw)| merged_patch(detail, raw, &req.patch))
        .collect();
    let fields = patched_field_names(&req.patch);
    let mut tx = match db.transaction().await {
        Ok(tx) => tx,
        Err(e) => {
            tracing::warn!(error = %e, "bulk-edit transaction failed");
            return internal_error();
        }
    };
    for book in &merged {
        if let Err(e) = book.apply(&mut tx).await {
            tracing::warn!(error = %e, "bulk metadata patch failed");
            return internal_error();
        }
    }
    let payload = serde_json::json!({
        "book_uuids": uuids,
        "by_user_id": ctx.user_id,
        "fields": fields,
    })
    .to_string();
    if let Err(e) = tx.outbox_emit("books.bulk_edited", &payload).await {
        tracing::warn!(error = %e, "bulk-edit audit failed");
        return internal_error();
    }
    if let Err(e) = tx.commit().await {
        tracing::warn!(error = %e, "bulk-edit commit failed");
        return internal_error();
    }
    let updated = merged.len() as i64;
    Json(BulkEditResponse { updated, uuids }).into_response()
}
