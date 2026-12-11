//! FTS search (`GET /api/v1/search`).

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::books::book_file_name;
use crate::dto_search::{
    FacetCountDto, SearchFacetsDto, SearchHitDto, SearchQuery, SearchResponse,
};
use crate::errors::{db_unavailable, internal_error, parse_pagination, problem};
use crate::session::authenticated_user;
use crate::state::AppState;

/// Hard cap for the search `q` parameter (characters, before trimming).
const MAX_SEARCH_QUERY_LEN: usize = 500;

#[utoipa::path(
    get,
    path = "/api/v1/search",
    tag = "search",
    description = "Full-text search over visible books (FTS5): only books with >=1 accessible present file match. `total` and `facets` are computed over the whole post-filter match set, before pagination, so inaccessible books leak through neither counts nor facet values. `q` is required and must be non-empty after trimming (else 400 `invalid_input`). Pagination is limit/offset like `/books`.",
    params(("q" = Option<String>, Query, description = "Full-text query (required, non-empty)"), ("limit" = Option<i64>, Query, description = "Page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Page offset (default 0)")),
    responses(
        (status = 200, description = "Search hits with post-filter total + facets", body = SearchResponse),
        (status = 400, description = "Missing/empty/oversized query", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn search_books(
    State(state): State<AppState>,
    headers: HeaderMap,
    query: Result<Query<SearchQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let params = match query {
        Ok(q) => q.0,
        Err(e) => {
            tracing::warn!(error = %e, "search query rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid search parameters",
            );
        }
    };
    let q = params.q.unwrap_or_default();
    if q.trim().is_empty() || q.chars().count() > MAX_SEARCH_QUERY_LEN {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "q is required and must be non-empty",
        );
    }
    let (limit, offset) = parse_pagination(params.limit, params.offset);
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let (rows, total, facets) = match db
        .search_visible_books(ctx.user_id, ctx.is_admin(), &q, limit, offset)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "search failed");
            return internal_error();
        }
    };
    let items: Vec<SearchHitDto> = rows
        .into_iter()
        .map(|r| SearchHitDto {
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
            rank: r.rank,
            snippet: r.snippet,
        })
        .collect();
    let facet = |v: Vec<lgl_storage::FacetCount>| {
        v.into_iter()
            .map(|f| FacetCountDto {
                name: f.name,
                count: f.count,
            })
            .collect::<Vec<_>>()
    };
    Json(SearchResponse {
        items,
        total,
        limit,
        offset,
        facets: SearchFacetsDto {
            authors: facet(facets.authors),
            series: facet(facets.series),
            languages: facet(facets.languages),
            formats: facet(facets.formats),
        },
    })
    .into_response()
}
