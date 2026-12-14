//! Reader configuration (`GET /api/v1/reader-config`).
//!
//! Authenticated (any scope the shared `authenticated_user` gate
//! allows: session or read-scoped bearer; 401 otherwise), no
//! secrets — the only value is the operator-configured isolated
//! reader origin (or its absence). The frontend uses it to pick
//! the iframe `src` (isolated origin vs warned dev fallback).

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_reader::{ReaderConfigDto, ReaderMode};
use crate::session::authenticated_user;
use crate::state::AppState;

/// Normalised reader base URL: trimmed, trailing slashes stripped,
/// empty/whitespace-only treated as unset (dev fallback). Only
/// `http(s)://` origins are accepted (fail closed to dev fallback):
/// the frontend uses this value verbatim as an iframe `src`, so a
/// `javascript:`/`data:` value must never survive normalisation
/// even though the config itself is operator-trusted. The frontend
/// concatenates `{reader_base_url}/reader?...`, so a configured
/// trailing slash must not double.
pub(crate) fn normalised_reader_base_url(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return None;
    }
    Some(trimmed.trim_end_matches('/').to_string())
}

#[utoipa::path(
    get,
    path = "/api/v1/reader-config",
    tag = "reader",
    description = "Reader delivery configuration (Phase 4 slice 1). Authenticated, any scope. Reports the isolated reader origin or its absence (dev fallback); contains no secrets.",
    responses(
        (status = 200, description = "Reader configuration", body = ReaderConfigDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "Database unavailable", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn reader_config(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = authenticated_user(&state, &headers).await {
        return resp;
    }
    let reader_base_url = normalised_reader_base_url(state.reader_base_url.as_deref());
    let mode = if reader_base_url.is_some() {
        ReaderMode::Isolated
    } else {
        ReaderMode::DevFallback
    };
    Json(ReaderConfigDto {
        reader_base_url,
        mode,
    })
    .into_response()
}
