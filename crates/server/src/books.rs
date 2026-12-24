//! Book list (`GET /api/v1/books`) + the `file_name` display fallback.

use axum::Json;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_books::{AuthorRef, BookDto, BookListQuery, BookListResponse};
use crate::errors::{internal_error, problem};
use crate::progress::progress_by_uuid;
use crate::session::authenticated_page;
use crate::state::AppState;
use axum::http::StatusCode;

/// Resolve the `?collection=` listing filter (Phase 6): a collection
/// NAME, matched exactly among the collections the caller may read
/// (admins: all of them). Nonexistent and unreadable names answer
/// identically — 400 `invalid_input` "unknown collection" (collection
/// names are listable through `/collections`, so there is no oracle
/// in the distinction).
pub(crate) async fn resolve_collection_filter(
    db: &lgl_storage::Db,
    ctx: &lgl_auth::AuthnContext,
    name: Option<String>,
) -> Result<Option<i64>, Response> {
    let Some(name) = name else {
        return Ok(None);
    };
    match db.visible_collections(ctx.user_id, ctx.is_admin()).await {
        Ok(collections) => match collections.iter().find(|c| c.name == name) {
            Some(c) => Ok(Some(c.id)),
            None => Err(problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "unknown collection",
            )),
        },
        Err(e) => {
            tracing::warn!(error = %e, "collection filter resolve failed");
            Err(internal_error())
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/books",
    tag = "books",
    description = "Books visible to the caller (≥1 present file in a readable collection; checked in SQL). Pagination is limit/offset: `limit` defaults to 50 (max 200), `offset` defaults to 0; out-of-range values are clamped. `total` counts after filtering. `collection` limits the listing to one collection by name (must be readable to the caller, else 400 `invalid_input`).",
    params(("limit" = Option<i64>, Query, description = "Page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Page offset (default 0)"), ("collection" = Option<String>, Query, description = "Limit to one collection by name (must be readable, else 400 invalid_input)")),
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
    // Read the collection name before the params move into
    // `authenticated_page` (it only returns the clamped pagination).
    let collection_name: Option<String> = query.as_ref().ok().and_then(|q| q.collection.clone());
    let (ctx, db, (limit, offset)) = match authenticated_page(
        &state,
        &headers,
        query,
        "books pagination rejected",
        "invalid pagination parameters",
    )
    .await
    {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let collection_id = match resolve_collection_filter(&db, &ctx, collection_name).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let is_admin = ctx.is_admin();
    let listed = match collection_id {
        Some(collection_id) => {
            db.list_visible_books_in_collection(ctx.user_id, is_admin, collection_id, limit, offset)
                .await
        }
        None => {
            db.list_visible_books(ctx.user_id, is_admin, limit, offset)
                .await
        }
    };
    let (rows, total) = match listed {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "books list failed");
            return internal_error();
        }
    };
    // Per-user display fields (progress/rating) attach post-filter:
    // the rows are already visible, so the extra lookup cannot leak.
    let uuids: Vec<String> = rows.iter().map(|r| r.uuid.clone()).collect();
    let progress = progress_by_uuid(&db, ctx.user_id, &uuids).await;
    let items: Vec<BookDto> = rows
        .into_iter()
        .map(|r| {
            let mut dto = book_dto(r);
            if let Some((rating, percent, updated)) = progress.get(&dto.uuid) {
                dto.user_rating = *rating;
                dto.progress_percent = *percent;
                dto.progress_updated_at = updated.clone();
            }
            dto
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
        authors: r.authors.into_iter().map(AuthorRef::from).collect(),
        user_rating: None,
        progress_percent: None,
        progress_updated_at: None,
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
