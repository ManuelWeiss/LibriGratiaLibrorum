//! Missing-file + duplicate-group listings.

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::books::file_basename;
use crate::dto_books::BookListQuery;
use crate::dto_search::{
    DuplicateFileDto, DuplicateGroupDto, DuplicatesResponse, MissingItemDto, MissingResponse,
};
use crate::errors::{db_unavailable, internal_error, parse_pagination, problem};
use crate::session::authenticated_user;
use crate::state::AppState;

#[utoipa::path(
    get,
    path = "/api/v1/books/missing",
    tag = "books",
    description = "Files marked missing in collections the caller may read (hidden books excluded). Filtered by collection access in SQL like search; the present-file test is deliberately not applied (a book whose only file is missing has no present file, and this listing is where it must be found).",
    params(("limit" = Option<i64>, Query, description = "Page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Page offset (default 0)")),
    responses(
        (status = 200, description = "Missing files with post-filter total", body = MissingResponse),
        (status = 400, description = "Invalid pagination parameters", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn list_missing(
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
            tracing::warn!(error = %e, "missing pagination rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid pagination parameters",
            );
        }
    };
    let (limit, offset) = parse_pagination(params.limit, params.offset);
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let (rows, total) = match db
        .list_visible_missing(ctx.user_id, ctx.is_admin(), limit, offset)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "missing list failed");
            return internal_error();
        }
    };
    let items: Vec<MissingItemDto> = rows
        .into_iter()
        .map(|r| MissingItemDto {
            book_uuid: r.book_uuid,
            title: r.title,
            file_id: r.file_id,
            filename: file_basename(&r.rel_path_raw).to_string(),
            missing_since: r.missing_since,
            collection_uuid: r.collection_uuid,
            collection_name: r.collection_name,
        })
        .collect();
    Json(MissingResponse {
        items,
        total,
        limit,
        offset,
    })
    .into_response()
}

#[utoipa::path(
    get,
    path = "/api/v1/duplicates",
    tag = "books",
    description = "Exact-duplicate groups (same full content hash on >=2 present files of non-hidden books). Filtered like search, strictly: a group is listed only when every present file carrying its hash is in a collection the caller may read, so a copy in another user's collection hides the whole group from both sides instead of leaking its existence through a partial group. Pagination is limit/offset over groups.",
    params(("limit" = Option<i64>, Query, description = "Group page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Group page offset (default 0)")),
    responses(
        (status = 200, description = "Duplicate groups with post-filter total", body = DuplicatesResponse),
        (status = 400, description = "Invalid pagination parameters", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn list_duplicates(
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
            tracing::warn!(error = %e, "duplicates pagination rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid pagination parameters",
            );
        }
    };
    let (limit, offset) = parse_pagination(params.limit, params.offset);
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let (groups, total) = match db
        .list_visible_duplicate_groups(ctx.user_id, ctx.is_admin(), limit, offset)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "duplicates list failed");
            return internal_error();
        }
    };
    let groups: Vec<DuplicateGroupDto> = groups
        .into_iter()
        .map(|g| {
            let file_count = g.files.len() as i64;
            DuplicateGroupDto {
                content_hash: g.content_hash,
                book_count: g.book_count,
                file_count,
                files: g
                    .files
                    .into_iter()
                    .map(|f| DuplicateFileDto {
                        book_uuid: f.book_uuid,
                        title: f.title,
                        file_id: f.file_id,
                        filename: file_basename(&f.rel_path_raw).to_string(),
                        format: f.format,
                        collection_uuid: f.collection_uuid,
                        collection_name: f.collection_name,
                    })
                    .collect(),
            }
        })
        .collect();
    Json(DuplicatesResponse {
        groups,
        total,
        limit,
        offset,
    })
    .into_response()
}
