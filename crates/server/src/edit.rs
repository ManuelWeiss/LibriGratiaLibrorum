//! Single-book metadata edit (`PATCH /api/v1/books/{uuid}`).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::book_detail::detail_relations;
use crate::books::{book_dto, file_basename};
use crate::dto_books::{BookDetailDto, BookFileDto};
use crate::dto_edit::BookPatch;
use crate::edit_model::merged_patch;
use crate::edit_validate::{load_for_edit, locked_check, patched_field_names, validate_patch};
use crate::errors::{
    db_unavailable, forbidden_response, internal_error, not_found_response, problem,
    require_write_scope,
};
use crate::session::authenticated_user;
use crate::state::AppState;

#[utoipa::path(
    patch,
    path = "/api/v1/books/{uuid}",
    tag = "books",
    description = "Edit book metadata (scalars: title, series, series_index, publisher, pubdate, language, description, source_rating; relations: authors list in order, tags list, identifiers scheme→value map). Requires write on >=1 collection of the book; invisible/nonexistent/hidden uuids are the identical 404 as book detail, and a visible but read-only book is 403. Calibre-locked fields (including aliases, and title_sort when the title changes) are rejected 422 `locked_field`. Absent fields are unchanged, explicit null or an empty list/map clears the field, and title_sort is recomputed from a new title. Unknown fields are rejected 400. The edit and its outbox audit event commit atomically.",
    params(("uuid" = String, Path, description = "Book uuid")),
    request_body = BookPatch,
    responses(
        (status = 200, description = "Updated book with its readable files", body = BookDetailDto),
        (status = 400, description = "Invalid patch", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Book visible but not writable by the caller", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book not found or not visible (identical either way)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "A patched field is locked", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn patch_book(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
    body: Result<Json<BookPatch>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_write_scope(&ctx) {
        return resp;
    }
    let Json(patch) = match body {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "patch body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    if let Err(resp) = validate_patch(&patch) {
        return resp;
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let loaded = match load_for_edit(db, ctx.user_id, ctx.is_admin(), &uuid).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some((detail, raw, writable)) = loaded else {
        return not_found_response();
    };
    if !writable {
        return forbidden_response();
    }
    if let Err(resp) = locked_check(&patch, &raw) {
        return resp;
    }
    let merged = merged_patch(&detail, &raw, &patch);
    let fields = patched_field_names(&patch);
    let mut tx = match db.transaction().await {
        Ok(tx) => tx,
        Err(e) => {
            tracing::warn!(error = %e, "edit transaction failed");
            return internal_error();
        }
    };
    if let Err(e) = merged.apply(&mut tx).await {
        tracing::warn!(error = %e, "metadata patch failed");
        return internal_error();
    }
    let payload = serde_json::json!({
        "book_uuid": uuid,
        "by_user_id": ctx.user_id,
        "fields": fields,
    })
    .to_string();
    if let Err(e) = tx.outbox_emit("book.metadata_edited", &payload).await {
        tracing::warn!(error = %e, "metadata edit audit failed");
        return internal_error();
    }
    if let Err(e) = tx.commit().await {
        tracing::warn!(error = %e, "metadata edit commit failed");
        return internal_error();
    }
    // Re-read through the same visibility policy for the response.
    let row = match db
        .visible_book_detail(ctx.user_id, ctx.is_admin(), &uuid)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "patched book re-read failed");
            return internal_error();
        }
    };
    let files = match db
        .visible_book_files(ctx.user_id, ctx.is_admin(), row.id)
        .await
    {
        Ok(files) => files,
        Err(e) => {
            tracing::warn!(error = %e, "patched book files failed");
            return internal_error();
        }
    };
    let (authors, tags, identifiers) = match detail_relations(db, row.id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let base = book_dto(row);
    Json(BookDetailDto {
        uuid: base.uuid,
        title: base.title,
        title_sort: base.title_sort,
        series: base.series,
        series_index: base.series_index,
        publisher: base.publisher,
        pubdate: base.pubdate,
        language: base.language,
        source_rating: base.source_rating,
        authors,
        file_name: base.file_name,
        tags,
        identifiers,
        files: files
            .into_iter()
            .map(|f| BookFileDto {
                id: f.id,
                filename: file_basename(&f.rel_path_raw).to_string(),
                format: f.format,
                size: f.size,
            })
            .collect(),
    })
    .into_response()
}
