//! FTS search (`GET /api/v1/search`).

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::books::{book_file_name, resolve_collection_filter};
use crate::dto_books::{AuthorRef, BookDto};
use crate::dto_search::{
    FacetCountDto, SearchFacetsDto, SearchHitDto, SearchQuery, SearchResponse,
};
use crate::errors::{internal_error, parse_pagination, problem, query_params};
use crate::progress::progress_by_uuid;
use crate::session::{authenticated_user, db_ref};
use crate::state::AppState;

/// Hard cap for the search `q` parameter (characters, before trimming).
pub(crate) const MAX_SEARCH_QUERY_LEN: usize = 500;

/// Build one search hit from a search row (the same core book fields
/// as [`crate::books::book_dto`], plus the FTS rank + snippet). The
/// row is destructured so the two DTO conversions share no field-list
/// spelling.
fn search_hit_dto(r: lgl_storage::SearchRow) -> SearchHitDto {
    let lgl_storage::SearchRow {
        book_id: _,
        uuid,
        title,
        title_sort,
        series_name,
        series_index,
        publisher_name,
        pubdate,
        language,
        source_rating,
        authors,
        first_file_rel_path_raw,
        rank,
        snippet,
    } = r;
    let base = BookDto {
        uuid,
        title,
        title_sort,
        series: series_name,
        series_index,
        publisher: publisher_name,
        pubdate,
        language,
        source_rating,
        authors: authors.into_iter().map(AuthorRef::from).collect(),
        file_name: book_file_name(first_file_rel_path_raw.as_deref()),
        user_rating: None,
        progress_percent: None,
        progress_updated_at: None,
    };
    SearchHitDto {
        uuid: base.uuid,
        title: base.title,
        title_sort: base.title_sort,
        series: base.series,
        series_index: base.series_index,
        publisher: base.publisher,
        pubdate: base.pubdate,
        language: base.language,
        source_rating: base.source_rating,
        authors: base.authors,
        file_name: base.file_name,
        rank,
        snippet,
        user_rating: None,
        progress_percent: None,
        progress_updated_at: None,
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/search",
    tag = "search",
    description = "Full-text search over visible books (FTS5): only books with >=1 accessible present file match. `total` and `facets` are computed over the whole post-filter match set, before pagination, so inaccessible books leak through neither counts nor facet values. `q` is required and must be non-empty after trimming (else 400 `invalid_input`). Pagination is limit/offset like `/books`. `collection` limits the search to one collection by name (must be readable to the caller, else 400 `invalid_input`).",
    params(("q" = String, Query, description = "Full-text query (required, non-empty)"), ("limit" = Option<i64>, Query, description = "Page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Page offset (default 0)"), ("collection" = Option<String>, Query, description = "Limit to one collection by name (must be readable, else 400 invalid_input)")),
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
    let params = match query_params(query, "search query rejected", "invalid search parameters") {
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
    let collection_id = match resolve_collection_filter(db, &ctx, params.collection.clone()).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let (rows, total, facets) = match db
        .search_visible_books(
            ctx.user_id,
            ctx.is_admin(),
            &q,
            collection_id,
            limit,
            offset,
        )
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "search failed");
            return internal_error();
        }
    };
    // Per-user display fields attach post-filter (same rule as the
    // book list: the hits are already visible, so the lookup leaks
    // nothing).
    let uuids: Vec<String> = rows.iter().map(|r| r.uuid.clone()).collect();
    let progress = progress_by_uuid(db, ctx.user_id, &uuids).await;
    let items: Vec<SearchHitDto> = rows
        .into_iter()
        .map(search_hit_dto)
        .map(|mut hit| {
            if let Some((rating, percent, updated)) = progress.get(&hit.uuid) {
                hit.user_rating = *rating;
                hit.progress_percent = *percent;
                hit.progress_updated_at = updated.clone();
            }
            hit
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
