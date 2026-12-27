//! Provider candidate search (`GET /api/v1/books/{uuid}/provider-candidates`).
//!
//! Authz mirrors metadata edit: write on ≥1 collection of the book
//! (invisible/nonexistent/hidden identical 404; visible-but-read-only
//! 403; bearers need `write`). Writer-only is deliberate — every call is
//! an outbound fetch, and read-only callers must not get a fetch
//! amplifier. The handler only reads the book to build the query and
//! returns whatever the provider answers (no DB writes).

use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_providers::{
    ProviderCandidateDto, ProviderCandidatesQuery, ProviderCandidatesResponse,
};
use crate::egress::FetchLimits;
use crate::errors::{
    forbidden_response, internal_error, not_found_response, provider_unavailable, query_params,
    unknown_provider_response,
};
use crate::providers::{SUPPORTED_PROVIDERS, openlibrary};
use crate::session::{authenticated_writer, db_ref};
use crate::state::AppState;

/// Candidate page size (bounds the provider payload).
const CANDIDATE_LIMIT: usize = 5;

/// Outbound fetch limits (10s total across hops; 1MiB body cap —
/// responses are tens of KiB, so the cap is ~20× headroom).
const PROVIDER_TIMEOUT: Duration = Duration::from_secs(10);
const PROVIDER_MAX_BYTES: usize = 1024 * 1024;

fn provider_limits(state: &AppState) -> FetchLimits {
    let mut limits = FetchLimits::new(PROVIDER_TIMEOUT, PROVIDER_MAX_BYTES);
    limits.allow_redirects = true;
    #[cfg(test)]
    {
        // Test mirror only (production has no loopback bypass).
        if state.test_provider_base.is_some() {
            limits.allow_loopback = true;
        }
    }
    #[cfg(not(test))]
    {
        let _ = state;
    }
    limits
}

/// First usable `isbn`-scheme identifier as a normalized ISBN.
/// `None` means title/author search.
fn pick_isbn(identifiers: &[(String, String)]) -> Option<String> {
    identifiers
        .iter()
        .find(|(scheme, _)| {
            let scheme = scheme.trim().to_ascii_lowercase();
            scheme == "isbn" || scheme.starts_with("isbn_") || scheme.starts_with("isbn-")
        })
        .map(|(_, value)| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .and_then(|value| openlibrary::normalize_isbn(&value))
}

/// First author for the query part (position-ordered list).
fn first_author(authors: &[lgl_storage::AuthorRef]) -> Option<&str> {
    authors
        .first()
        .map(|a| a.name.trim())
        .filter(|s| !s.is_empty())
}

#[utoipa::path(
    get,
    path = "/api/v1/books/{uuid}/provider-candidates",
    tag = "providers",
    description = "Metadata-provider candidates for a book (suggestions only; nothing is stored). Query is the book's ISBN when the book carries an `isbn`-scheme identifier (`/isbn/{isbn}.json`), else its title + first author (`/search.json?q=…`, limit 5). All traffic goes through the SSRF egress guard (redirects re-validated, 10s total deadline, 1MiB cap). Authz mirrors single-book metadata edit: write on ≥1 collection of the book required — invisible/nonexistent/hidden uuids are the identical 404, visible-but-read-only is 403, and bearer tokens need the `write` scope (same 401 as edit). `?provider=` is `openlibrary` (absent means `openlibrary`); any other value is 422 listing the supported values (the future-provider extension point, never 404). Provider egress/payload failures are a generic 502 `provider_unavailable` (the underlying guard error is logged, never echoed). An ISBN unknown to the provider is 200 with an empty list.",
    params(("uuid" = String, Path, description = "Book uuid"), ("provider" = Option<String>, Query, description = "Metadata provider (`openlibrary`; absent means `openlibrary`)")),
    responses(
        (status = 200, description = "Provider candidates (suggestions only)", body = ProviderCandidatesResponse),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Book visible but not writable by the caller", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book not found or not visible (identical either way)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Unknown provider", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 502, description = "Provider request failed", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn provider_candidates(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
    query: Result<Query<ProviderCandidatesQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let ctx = match authenticated_writer(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let params = match query_params(
        query,
        "provider candidates query rejected",
        "invalid provider candidates parameters",
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    // Validated before any book lookup (not a secret; 422 leaks nothing).
    let provider = params.provider.as_deref().unwrap_or("openlibrary");
    if !SUPPORTED_PROVIDERS.contains(&provider) {
        return unknown_provider_response(provider);
    }
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    let is_admin = ctx.is_admin();
    let row = match db.visible_book_detail(ctx.user_id, is_admin, &uuid).await {
        Ok(Some(row)) => row,
        Ok(None) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "provider candidates visibility check failed");
            return internal_error();
        }
    };
    let writable = match db.book_is_writable(ctx.user_id, is_admin, &uuid).await {
        Ok(w) => w,
        Err(e) => {
            tracing::warn!(error = %e, "provider candidates write check failed");
            return internal_error();
        }
    };
    if !writable {
        return forbidden_response();
    }
    let identifiers = match db.book_identifiers(row.id).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "provider candidates identifiers failed");
            return internal_error();
        }
    };
    let isbn = pick_isbn(&identifiers);
    let title = if row.title.trim().is_empty() {
        None
    } else {
        Some(row.title.trim())
    };
    let author = first_author(&row.authors);
    let base = state.provider_base();
    let limits = provider_limits(&state);
    let result = openlibrary::search_candidates(
        isbn.as_deref(),
        title,
        author,
        CANDIDATE_LIMIT,
        limits,
        &base,
    )
    .await;
    let candidates = match result {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "provider candidates fetch failed");
            return provider_unavailable();
        }
    };
    Json(ProviderCandidatesResponse {
        candidates: candidates
            .into_iter()
            .map(|c| ProviderCandidateDto {
                ol_key: c.ol_key,
                title: c.title,
                authors: c.authors,
                first_publish_year: c.first_publish_year,
                isbn: c.isbn,
                cover_id: c.cover_id,
            })
            .collect(),
    })
    .into_response()
}
