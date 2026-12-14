//! Inline book-file content (`GET /api/v1/books/{uuid}/files/{file_id}/content`).
//!
//! Slice 1 of Phase 4 Reader (plan §12 item 1): the cookie-authed
//! parent page fetches the bytes same-origin and hands them to the
//! sandboxed reader iframe via `postMessage` — the iframe itself
//! never carries app cookies. This endpoint is the same per-file
//! read as download (`visible_book_file`, identical 404 for
//! invisible/nonexistent, 401 for unauthenticated), served inline
//! from the single opened fd (never re-opened by path, plan §11)
//! with the same content sniff as download.
//!
//! Headers: sniffed `Content-Type`, bare `Content-Disposition:
//! inline` (no filename, so no path/name leak — the reader title
//! comes from book detail, not the file name), `Content-Length`,
//! `X-Content-Type-Options: nosniff` (global layer),
//! `Content-Security-Policy: default-src 'none'; sandbox` (set
//! here; the app's global CSP layer is `if_not_present` so this
//! sandboxed policy survives — see `app.rs`), and
//! `Accept-Ranges: bytes` reserved for slice 2.
//!
//! TODO(slice 2): `Range` requests are NOT honored in slice 1 —
//! the whole file is streamed like download. `Accept-Ranges:
//! bytes` is advertised as reserved so clients can rely on the
//! future contract; slice 2 must implement 206/416 before epub.js
//! seeks.

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::download::{open_visible_book_file, sniff_download_mime, spawn_fd_stream};
use crate::session::{authenticated_user, db_ref};
use crate::state::AppState;

#[utoipa::path(
    get,
    path = "/api/v1/books/{uuid}/files/{file_id}/content",
    tag = "books",
    description = "Inline content of one exact `book_files` row for the reader (Phase 4 slice 1). Same per-file read as download (IDOR-safe identical 404, 401 unauthenticated), MIME sniffed from content, bytes streamed from the single opened fd, `Content-Disposition: inline` with no filename. No `Range` in slice 1 (whole-file stream; slice-2 TODO). Example: `Content-Type: application/epub+zip`, `Content-Disposition: inline`, `Content-Security-Policy: default-src 'none'; sandbox`.",
    params(("uuid" = String, Path, description = "Book uuid"), ("file_id" = i64, Path, description = "book_files row id")),
    responses(
        (status = 200, description = "File bytes inline (sniffed content type, sandboxed CSP)", content((Vec<u8> = "application/epub+zip", example = json!([80, 75, 3, 4])), (Vec<u8> = "application/x-mobipocket-ebook"), (Vec<u8> = "application/octet-stream"))),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book/file not found or not readable (identical either way)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "File authorized but unavailable on disk", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn book_file_content(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((uuid, file_id_raw)): Path<(String, String)>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    let opened_file = match open_visible_book_file(
        db,
        ctx.user_id,
        ctx.is_admin(),
        &uuid,
        &file_id_raw,
        "content lookup/open failed",
    )
    .await
    {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let mime = sniff_download_mime(&opened_file.head);
    let total = opened_file.total;
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("inline"),
    );
    headers.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&total.to_string()).expect("content-length is numeric"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    headers.insert(
        HeaderName::from_static("accept-ranges"),
        HeaderValue::from_static("bytes"),
    );
    (
        StatusCode::OK,
        headers,
        Body::from_stream(spawn_fd_stream(opened_file.opened, total)),
    )
        .into_response()
}
