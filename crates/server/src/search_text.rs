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
    description = "Full-text search over indexed EPUB body text: only hits whose book has a present file in a collection the caller may read match. `q` is required and must be non-empty after trimming (else 400 `invalid_input`). Pagination is limit/offset like `/search`. `mode` is `fulltext` (FTS5 only), `semantic` (vectors only), or `hybrid` (Reciprocal Rank Fusion of both, k=60, top-40 per source); when absent it defaults to `hybrid` when semantic vectors are available and `fulltext` otherwise. Never an error when embeddings are off: the request degrades to `fulltext` and the response `mode` reports the effective mode.",
    params(("q" = String, Query, description = "Full-text query (required, non-empty)"), ("mode" = Option<String>, Query, description = "Search mode: fulltext | semantic | hybrid (default hybrid when vectors exist, else fulltext)"), ("limit" = Option<i64>, Query, description = "Page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Page offset (default 0)")),
    responses(
        (status = 200, description = "Full-text chunk hits", body = TextSearchResponse),
        (status = 400, description = "Missing/empty/oversized query or unknown mode", body = ProblemDetails, content_type = "application/problem+json"),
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
    // Mode parameter: unknown values are a 400 (never a silent guess).
    let requested = match params.mode.as_deref() {
        None => None,
        Some(m) => {
            let lower = m.to_ascii_lowercase();
            match lgl_storage::TextSearchMode::parse(&lower) {
                Some(mode) => Some(mode),
                None => {
                    return problem(
                        StatusCode::BAD_REQUEST,
                        "invalid_input",
                        "mode must be fulltext, semantic or hybrid",
                    );
                }
            }
        }
    };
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

    // Effective mode resolution. Default (no `mode` param): hybrid when
    // embeddings are configured AND vectors exist, else fulltext. An
    // explicit semantic/hybrid request without a usable provider or
    // vectors degrades (warn-logged, never an error) to fulltext.
    let embedder = state.embedder.clone();
    let has_vectors = db.has_vectors().await.unwrap_or(false);
    let mode = match requested {
        Some(m) => m,
        None => {
            if embedder.is_some() && has_vectors {
                lgl_storage::TextSearchMode::Hybrid
            } else {
                lgl_storage::TextSearchMode::Fulltext
            }
        }
    };
    let use_semantic = matches!(
        mode,
        lgl_storage::TextSearchMode::Semantic | lgl_storage::TextSearchMode::Hybrid
    ) && embedder.is_some()
        && has_vectors;
    // Embed the query ONCE when the effective path needs it. Provider
    // failures (model not downloaded yet, inference error, feature
    // disabled) warn and degrade to fulltext — never a 500.
    let query_vec: Option<Vec<f32>> = if use_semantic {
        let provider = embedder.as_ref().expect("embedder checked above");
        match provider
            .embed_batch(std::slice::from_ref(&q), lgl_embed::EmbedInputType::Query)
            .await
        {
            Ok(mut v) if !v.is_empty() => {
                let vec = v.remove(0);
                if vec.len() == provider.dimensions() {
                    Some(vec)
                } else {
                    tracing::warn!(
                        "query embedding width {} != {}; degrading to fulltext",
                        vec.len(),
                        provider.dimensions()
                    );
                    None
                }
            }
            Ok(_) => None,
            Err(e) => {
                tracing::warn!(error = %e, "query embedding failed; degrading to fulltext");
                None
            }
        }
    } else {
        None
    };
    let effective_mode = if use_semantic && query_vec.is_some() {
        mode
    } else {
        lgl_storage::TextSearchMode::Fulltext
    };
    let (rows, total) = match db
        .search_text_full(
            &ids,
            &q,
            query_vec.as_deref(),
            effective_mode,
            limit,
            offset,
        )
        .await
    {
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
            rank: r.fused_score,
            fts_rank: r.fts_rank,
            vec_score: r.vec_score,
        })
        .collect();
    Json(TextSearchResponse {
        items,
        total,
        limit,
        offset,
        mode: effective_mode.as_str().to_string(),
    })
    .into_response()
}
