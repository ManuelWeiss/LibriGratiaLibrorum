//! Book detail (`GET /api/v1/books/{uuid}`) + relation read-out.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::books::{book_dto, file_basename};
use crate::dto_books::{BookDetailDto, BookFileDto};
use crate::errors::{internal_error, not_found_response};
use crate::progress::progress_display_fields;
use crate::session::authenticated_db;
use crate::state::AppState;

/// Build the `BookDetailDto` response for an already-authorized book
/// row: readable files + relations + the shared field mapping. The
/// `files_log` message is the handler-specific warn text for the file
/// lookup failure (kept per-handler so logs do not change).
pub(crate) async fn detail_response(
    db: &lgl_storage::Db,
    user_id: i64,
    is_admin: bool,
    files_log: &'static str,
    row: lgl_storage::VisibleBookRow,
) -> Response {
    let files = match db.visible_book_files(user_id, is_admin, row.id).await {
        Ok(files) => files,
        Err(e) => {
            tracing::warn!(error = %e, "{}", files_log);
            return internal_error();
        }
    };
    let (authors, tags, identifiers) = match detail_relations(db, row.id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    // Same write check the single-edit PATCH handler runs
    // (`load_for_edit`): ≥1 `present` file in a collection the caller
    // may write to. Computed for every detail response (GET and the
    // post-PATCH re-read) so the UI can gate the edit form on it.
    let editable = match db.book_is_writable(user_id, is_admin, &row.uuid).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "book detail writability failed");
            return internal_error();
        }
    };
    // Per-user progress/rating for this caller (best-effort display
    // fields: a failed lookup leaves them null, never a 500).
    let (user_rating, progress_percent, progress_updated_at) =
        match db.get_user_book_state(user_id, row.id).await {
            Ok(state) => progress_display_fields(state.as_ref()),
            Err(e) => {
                tracing::warn!(error = %e, "book detail progress failed");
                (None, None, None)
            }
        };
    let book = book_dto(row);
    Json(BookDetailDto {
        uuid: book.uuid,
        title: book.title,
        title_sort: book.title_sort,
        series: book.series,
        series_index: book.series_index,
        publisher: book.publisher,
        pubdate: book.pubdate,
        language: book.language,
        source_rating: book.source_rating,
        authors,
        file_name: book.file_name,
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
        editable,
        user_rating,
        progress_percent,
        progress_updated_at,
    })
    .into_response()
}

/// Relation values for a detail response: the ordered author list
/// joined as the legacy `authors` string (position order, so a
/// multi-author edit round-trips deterministically), tags by name,
/// and identifiers as a scheme → value map.
pub(crate) async fn detail_relations(
    db: &lgl_storage::Db,
    book_id: i64,
) -> Result<
    (
        Option<String>,
        Vec<String>,
        std::collections::BTreeMap<String, String>,
    ),
    Response,
> {
    let author_names = db.book_author_names(book_id).await.map_err(|e| {
        tracing::warn!(error = %e, "book detail authors failed");
        internal_error()
    })?;
    let tag_names = db.book_tag_names(book_id).await.map_err(|e| {
        tracing::warn!(error = %e, "book detail tags failed");
        internal_error()
    })?;
    let pairs = db.book_identifiers(book_id).await.map_err(|e| {
        tracing::warn!(error = %e, "book detail identifiers failed");
        internal_error()
    })?;
    let authors = if author_names.is_empty() {
        None
    } else {
        Some(author_names.join(", "))
    };
    let identifiers = pairs
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();
    Ok((authors, tag_names, identifiers))
}

#[utoipa::path(
    get,
    path = "/api/v1/books/{uuid}",
    tag = "books",
    description = "One book visible to the caller (same rule as the list: ≥1 present file in a readable collection; hidden excluded). Invisible and nonexistent uuids are an identical 404. `files` lists only files the caller may read. `editable` reports write on ≥1 collection of the book (the PATCH gate); the server re-checks on PATCH regardless.",
    params(("uuid" = String, Path, description = "Book uuid")),
    responses(
        (status = 200, description = "Visible book with its readable files", body = BookDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book not found or not visible (identical either way)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn book_detail(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
) -> Response {
    let (ctx, db) = match authenticated_db(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let is_admin = ctx.is_admin();
    let row = match db.visible_book_detail(ctx.user_id, is_admin, &uuid).await {
        Ok(Some(row)) => row,
        Ok(None) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "book detail failed");
            return internal_error();
        }
    };
    detail_response(&db, ctx.user_id, is_admin, "book detail files failed", row).await
}
