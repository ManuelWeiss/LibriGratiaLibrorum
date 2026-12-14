//! Book cover (`GET /api/v1/books/{uuid}/cover`).
//!
//! This is the OPDS image link target, so it accepts the same
//! credentials as the feeds (cookie, Bearer, or Basic under the OPDS
//! transport policy — see `crate::opds`).

use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;
use std::net::SocketAddr;

use crate::errors::{file_unavailable, internal_error, not_found_response};
use crate::opds::opds_authenticated_user;
use crate::session::db_ref;
use crate::state::AppState;

/// Content-addressed cover cache names produced by the scanner:
/// `{64 lowercase hex}.png`. Anything else in the assets table is not
/// a cache name and is never joined onto a path.
fn is_cover_cache_name(name: &str) -> bool {
    name.len() == 68
        && name.ends_with(".png")
        && name[..64]
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

#[utoipa::path(
    get,
    path = "/api/v1/books/{uuid}/cover",
    tag = "books",
    description = "Cover image for a visible book, served from the content-addressed cache (`<data_dir>/cache`). Served only when the cover's source file is readable by the caller; otherwise (and for invisible/nonexistent books) the identical 404 as book detail. A readable cover whose cache file is missing is 503 `file_unavailable`. Auth is the OPDS link-target set (cookie, Bearer, or Basic under the OPDS transport policy) so OPDS readers can follow image links. Example: `Content-Type: image/png`.",
    params(("uuid" = String, Path, description = "Book uuid")),
    responses(
        (status = 200, description = "Cover PNG bytes", body = Vec<u8>, content_type = "image/png", example = json!([137, 80, 78, 71])),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book/cover not found or cover source not readable (identical either way)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "Cover authorized but cache file unavailable", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn book_cover(
    State(state): State<AppState>,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
) -> Response {
    let ip = connect.0.ip().to_string();
    let ctx = match opds_authenticated_user(&state, &headers, &ip).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    let row = match db
        .visible_book_cover(ctx.user_id, ctx.is_admin(), &uuid)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "cover lookup failed");
            return internal_error();
        }
    };
    if !is_cover_cache_name(&row.asset_path) {
        tracing::warn!(book_id = row.book_id, "cover asset is not a cache name");
        return not_found_response();
    }
    // Read-only: the cache path is built from the validated file name
    // under `<data_dir>/cache`; nothing is ever written here.
    let cache_path = state.data_dir.join("cache").join(&row.asset_path);
    let bytes = match tokio::fs::read(&cache_path).await {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::warn!(error = %e, book_id = row.book_id, "cover cache read failed");
            return file_unavailable();
        }
    };
    // Covers are stored re-encoded as PNG; refuse anything else rather
    // than serving tampered cache bytes under an image content type.
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        tracing::warn!(book_id = row.book_id, "cover cache entry is not PNG");
        return file_unavailable();
    }
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    (StatusCode::OK, headers, bytes).into_response()
}
