//! Book detail (`GET /api/v1/books/{uuid}`) + relation read-out.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::books::{book_dto, file_basename};
use crate::dto_books::{BookDetailDto, BookFileDto};
use crate::errors::{db_unavailable, internal_error, not_found_response};
use crate::session::authenticated_user;
use crate::state::AppState;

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
    description = "One book visible to the caller (same rule as the list: ≥1 present file in a readable collection; hidden excluded). Invisible and nonexistent uuids are an identical 404. `files` lists only files the caller may read.",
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
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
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
    let files = match db.visible_book_files(ctx.user_id, is_admin, row.id).await {
        Ok(files) => files,
        Err(e) => {
            tracing::warn!(error = %e, "book detail files failed");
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
