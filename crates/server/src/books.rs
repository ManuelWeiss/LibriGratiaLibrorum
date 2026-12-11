//! Book list (`GET /api/v1/books`) + the `file_name` display fallback.

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_books::{BookDto, BookListQuery, BookListResponse};
use crate::errors::{DEFAULT_BOOK_LIMIT, MAX_BOOK_LIMIT, db_unavailable, internal_error, problem};
use crate::session::authenticated_user;
use crate::state::AppState;

#[utoipa::path(
    get,
    path = "/api/v1/books",
    tag = "books",
    description = "Books visible to the caller (≥1 present file in a readable collection; checked in SQL). Pagination is limit/offset: `limit` defaults to 50 (max 200), `offset` defaults to 0; out-of-range values are clamped. `total` counts after filtering.",
    params(("limit" = Option<i64>, Query, description = "Page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Page offset (default 0)")),
    responses(
        (status = 200, description = "Visible books with post-filter total", body = BookListResponse),
        (status = 400, description = "Invalid pagination parameters", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn list_books(
    State(state): State<AppState>,
    headers: HeaderMap,
    query: Result<Query<BookListQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let params = match query {
        Ok(q) => q.0,
        Err(e) => {
            tracing::warn!(error = %e, "books pagination rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid pagination parameters",
            );
        }
    };
    let limit = params
        .limit
        .unwrap_or(DEFAULT_BOOK_LIMIT)
        .clamp(1, MAX_BOOK_LIMIT);
    let offset = params.offset.unwrap_or(0).max(0);
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let is_admin = ctx.is_admin();
    let (rows, total) = match db
        .list_visible_books(ctx.user_id, is_admin, limit, offset)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "books list failed");
            return internal_error();
        }
    };
    let items: Vec<BookDto> = rows
        .into_iter()
        .map(|r| BookDto {
            file_name: book_file_name(r.first_file_rel_path_raw.as_deref()),
            uuid: r.uuid,
            title: r.title,
            title_sort: r.title_sort,
            series: r.series_name,
            series_index: r.series_index,
            publisher: r.publisher_name,
            pubdate: r.pubdate,
            language: r.language,
            source_rating: r.source_rating,
            authors: r.authors,
        })
        .collect();
    Json(BookListResponse {
        items,
        total,
        limit,
        offset,
    })
    .into_response()
}

pub(crate) fn book_dto(r: lgl_storage::VisibleBookRow) -> BookDto {
    BookDto {
        file_name: book_file_name(r.first_file_rel_path_raw.as_deref()),
        uuid: r.uuid,
        title: r.title,
        title_sort: r.title_sort,
        series: r.series_name,
        series_index: r.series_index,
        publisher: r.publisher_name,
        pubdate: r.pubdate,
        language: r.language,
        source_rating: r.source_rating,
        authors: r.authors,
    }
}

/// File name component of a stored relative path (the path itself is
/// never exposed or used as a filesystem path by the server: I/O goes
/// through `SecureCollectionFs` with the stored raw/norm pair).
pub(crate) fn file_basename(rel_path_raw: &str) -> &str {
    rel_path_raw.rsplit('/').next().unwrap_or(rel_path_raw)
}

/// `file_name` display fallback from the storage row's first readable
/// file's raw path: basename only (the raw path is never exposed), or
/// `None` when the caller can read no file (or the stored name is
/// empty, which the scanner never writes).
pub(crate) fn book_file_name(first_file_rel_path_raw: Option<&str>) -> Option<String> {
    first_file_rel_path_raw
        .map(file_basename)
        .map(str::to_string)
        .filter(|name| !name.is_empty())
}
