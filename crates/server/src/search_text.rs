//! Full-text body search (`GET /api/v1/search/text`).

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_search::{TextSearchHitDto, TextSearchQuery, TextSearchResponse};
use crate::errors::{internal_error, parse_pagination, problem, query_params};
use crate::search::MAX_SEARCH_QUERY_LEN;
use crate::session::{authenticated_user, db_ref};
use crate::state::AppState;

#[utoipa::path(
    get,
    path = "/api/v1/search/text",
    tag = "search",
    description = "Full-text search over indexed EPUB body text (FTS5 chunks): only hits whose book has a present file in a collection the caller may read match. `q` is required and must be non-empty after trimming (else 400 `invalid_input`). Pagination is limit/offset like `/search`.",
    params(("q" = String, Query, description = "Full-text query (required, non-empty)"), ("limit" = Option<i64>, Query, description = "Page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Page offset (default 0)")),
    responses(
        (status = 200, description = "Full-text chunk hits", body = TextSearchResponse),
        (status = 400, description = "Missing/empty/oversized query", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn search_text_endpoint(
    State(state): State<AppState>,
    headers: HeaderMap,
    query: Result<Query<TextSearchQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let params = match query_params(
        query,
        "text search query rejected",
        "invalid search parameters",
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let q = params.q.unwrap_or_default();
    if q.trim().is_empty()
        || q.chars().count() > MAX_SEARCH_QUERY_LEN
        || q.chars().any(char::is_control)
    {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "q is required and must be non-empty",
        );
    }
    let (limit, offset) = parse_pagination(params.limit, params.offset);
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    let collections = match db.visible_collections(ctx.user_id, ctx.is_admin()).await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, "text search collections failed");
            return internal_error();
        }
    };
    let ids: Vec<i64> = collections.into_iter().map(|c| c.id).collect();
    let (rows, total) = match db.search_text(&ids, &q, limit, offset).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "text search failed");
            return internal_error();
        }
    };
    let items: Vec<TextSearchHitDto> = rows
        .into_iter()
        .map(|r| TextSearchHitDto {
            book_uuid: r.book_uuid,
            book_title: r.book_title,
            file_id: r.file_id,
            file_uuid: r.file_uuid,
            chapter_title: r.chapter_title,
            location: r.location,
            snippet: r.snippet,
            rank: r.rank,
        })
        .collect();
    Json(TextSearchResponse {
        items,
        total,
        limit,
        offset,
    })
    .into_response()
}
