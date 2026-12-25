//! Inline book-file content (`GET /api/v1/books/{uuid}/files/{file_id}/content`).
//!
//! Phase 4 Reader: the cookie-authed parent page fetches the bytes
//! same-origin and hands them to the sandboxed reader iframe via
//! `postMessage` — the iframe itself never carries app cookies.
//! This endpoint is the same per-file read as download
//! (`visible_book_file`, identical 404 for invisible/nonexistent,
//! 401 for unauthenticated), served inline from the single opened
//! fd (never re-opened by path, plan §11) with the same content
//! sniff as download.
//!
//! Headers: sniffed `Content-Type`, bare `Content-Disposition:
//! inline` (no filename, so no path/name leak — the reader title
//! comes from book detail, not the file name), `Content-Length`,
//! `X-Content-Type-Options: nosniff` (global layer),
//! `Content-Security-Policy: default-src 'none'; sandbox` (set
//! here; the app's global CSP layer is `if_not_present` so this
//! sandboxed policy survives — see `app.rs`), and
//! `Accept-Ranges: bytes`.
//!
//! Range (slice 2, RFC 9110 §14): a single byte-range is honoured
//! (`bytes=start-end`, `bytes=start-`, `bytes=-suffix`) with `206`,
//! `Content-Range` and slice `Content-Length`, streamed by seeking
//! the already-opened fd (never re-opening). Invalid or
//! unsatisfiable ranges are `416` with `Content-Range:
//! bytes */total` and a `problem+json` body
//! ([`crate::errors::range_not_satisfiable`]). Multi-range
//! requests are `416` by design (no `multipart/byteranges` —
//! documented in the OpenAPI description). No `Range` header is
//! `200` whole-file (download's behaviour is unchanged: it never
//! reads `Range` at all). Authz runs first: `401`/`404` outrank
//! `416`, so a range never leaks existence.

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::download::{OpenedBody, open_visible_book_file, sniff_download_mime, spawn_fd_stream};
use crate::errors::{file_unavailable, range_not_satisfiable};
use crate::session::{authenticated_user, db_ref};
use crate::state::AppState;

/// Parse a single byte-range against `total`, returning inclusive
/// `(start, end)`. `Err` covers both invalid syntax and
/// unsatisfiable ranges (the caller answers `416` either way):
/// multi-range (any comma), non-`bytes` unit, empty, non-numeric,
/// `start > end`, `start >= total`, and `-0`. Oversized `end`
/// clamps to `total - 1`; oversized suffix serves the whole file
/// (RFC 9110 §14.2). A zero-length file rejects every range.
///
/// Whitespace around the unit/value is tolerated; whitespace inside
/// the numbers is not (fails closed to `416`).
pub(crate) fn parse_single_range(value: &str, total: u64) -> Result<(u64, u64), ()> {
    if value.contains(',') {
        // Multi-range: no multipart/byteranges (documented).
        return Err(());
    }
    let v = value.trim();
    // Unit is case-insensitive per RFC; the rest is not.
    let rest = match v.get(..6) {
        Some(unit) if unit.eq_ignore_ascii_case("bytes=") => &v[6..],
        _ => return Err(()),
    };
    if total == 0 {
        return Err(());
    }
    let spec = rest.trim();
    if spec.is_empty() {
        return Err(());
    }
    // Exactly one dash separating the two parts (or one side empty).
    // More than one dash (or a dash with no side at all) is invalid.
    let Some(dash) = spec.find('-') else {
        return Err(());
    };
    if spec[dash + 1..].contains('-') {
        return Err(());
    }
    let (start_s, end_s) = (&spec[..dash], &spec[dash + 1..]);
    if start_s.is_empty() && end_s.is_empty() {
        return Err(());
    }
    if start_s.is_empty() {
        // Suffix: last N bytes.
        let suffix: u64 = end_s.parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        if suffix >= total {
            return Ok((0, total - 1));
        }
        return Ok((total - suffix, total - 1));
    }
    let start: u64 = start_s.parse().map_err(|_| ())?;
    if start >= total {
        return Err(());
    }
    if end_s.is_empty() {
        // Open-ended: start to EOF.
        return Ok((start, total - 1));
    }
    let end: u64 = end_s.parse().map_err(|_| ())?;
    if end < start {
        return Err(());
    }
    Ok((start, end.min(total - 1)))
}

/// Headers shared by the 200 and 206 inline responses (the 416
/// helper in `errors` carries its own).
fn inline_headers(mime: &'static str, len: u64, content_range: Option<String>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("inline"),
    );
    headers.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&len.to_string()).expect("content-length is numeric"),
    );
    if let Some(cr) = content_range {
        headers.insert(
            HeaderName::from_static("content-range"),
            HeaderValue::from_str(&cr).expect("content-range is numeric"),
        );
    }
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    headers.insert(
        HeaderName::from_static("accept-ranges"),
        HeaderValue::from_static("bytes"),
    );
    headers
}

#[utoipa::path(
    get,
    path = "/api/v1/books/{uuid}/files/{file_id}/content",
    tag = "books",
    description = "Inline content of one exact `book_files` row for the reader (Phase 4). Same per-file read as download (IDOR-safe identical 404, 401 unauthenticated), MIME sniffed from content, bytes streamed from the single opened fd, `Content-Disposition: inline` with no filename. Single `Range: bytes=start-end`, `bytes=start-`, `bytes=-suffix` is honoured with 206 + `Content-Range`; invalid/unsatisfiable and multi-range requests are 416 with `Content-Range: bytes */total` (no `multipart/byteranges`). No `Range` is 200 whole-file. The download endpoint never honours `Range`. Example: `Content-Type: application/epub+zip`, `Content-Disposition: inline`, `Content-Security-Policy: default-src 'none'; sandbox`, `Accept-Ranges: bytes`.",
    params(("uuid" = String, Path, description = "Book uuid"), ("file_id" = i64, Path, description = "book_files row id")),
    responses(
        (status = 200, description = "File bytes inline, whole file (sniffed content type, sandboxed CSP)", content((Vec<u8> = "application/epub+zip", example = json!([80, 75, 3, 4])), (Vec<u8> = "application/x-mobipocket-ebook"), (Vec<u8> = "application/octet-stream"))),
        (status = 206, description = "Single byte-range slice (Content-Range + slice Content-Length)", content((Vec<u8> = "application/epub+zip", example = json!([80, 75, 3, 4])))),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book/file not found or not readable (identical either way)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 416, description = "Range invalid or unsatisfiable, or multi-range (Content-Range: bytes */total)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "File authorized but unavailable on disk", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn book_file_content(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((uuid, file_id_raw)): Path<(String, String)>,
) -> Response {
    // Authz first: 401 outranks 416, the identical 404 outranks 416.
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    let opened_file = match open_visible_book_file(
        &state,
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
    let total = opened_file.total;
    let _book_id = opened_file.book_id;
    match opened_file.body {
        OpenedBody::Local { mut opened, head } => {
            let mime = sniff_download_mime(&head);
            match headers.get(header::RANGE) {
                None => {
                    let out = inline_headers(mime, total, None);
                    (
                        StatusCode::OK,
                        out,
                        Body::from_stream(spawn_fd_stream(opened, total)),
                    )
                        .into_response()
                }
                Some(range_value) => {
                    let parsed = range_value
                        .to_str()
                        .ok()
                        .and_then(|v| parse_single_range(v, total).ok());
                    let Some((start, end)) = parsed else {
                        return range_not_satisfiable(total);
                    };
                    // Seek the already-open snapshot (never re-open by path).
                    // The sniff read above already rewound to 0; this seek is
                    // relative to that same fd.
                    use std::io::{Seek as _, SeekFrom};
                    if let Err(e) = opened.seek(SeekFrom::Start(start)) {
                        tracing::warn!(error = %e, "content range seek failed");
                        return file_unavailable();
                    }
                    let len = end - start + 1;
                    let cr = format!("bytes {start}-{end}/{total}");
                    let out = inline_headers(mime, len, Some(cr));
                    (
                        StatusCode::PARTIAL_CONTENT,
                        out,
                        Body::from_stream(spawn_fd_stream(opened, len)),
                    )
                        .into_response()
                }
            }
        }
        #[cfg(feature = "s3")]
        OpenedBody::S3 {
            store,
            bucket,
            key,
            version_id,
        } => {
            // Range is parsed against the stat total BEFORE any
            // `get_range` (416 outranks nothing new: 401/404 already
            // answered at open, and an unsatisfiable range makes no
            // body fetch). The parsed range is forwarded as the S3
            // range; the body is one `get_range` stream.
            match headers.get(header::RANGE) {
                None => {
                    let (head, stream) = match crate::download::s3_body_stream(
                        store.as_ref(),
                        &bucket,
                        &key,
                        lgl_s3::ByteRange::Whole,
                        version_id.as_deref(),
                        _book_id,
                        "content s3 get failed",
                    )
                    .await
                    {
                        Ok(v) => v,
                        Err(resp) => return resp,
                    };
                    let mime = sniff_download_mime(&head);
                    let out = inline_headers(mime, total, None);
                    (StatusCode::OK, out, Body::from_stream(stream)).into_response()
                }
                Some(range_value) => {
                    let parsed = range_value
                        .to_str()
                        .ok()
                        .and_then(|v| parse_single_range(v, total).ok());
                    let Some((start, end)) = parsed else {
                        return range_not_satisfiable(total);
                    };
                    // MIME head: from the body stream itself when the
                    // slice starts at 0; a small head probe otherwise
                    // (local sniffs offset 0 before seeking).
                    let head = if start == 0 {
                        None
                    } else {
                        match crate::download::s3_head_probe(
                            store.as_ref(),
                            &bucket,
                            &key,
                            version_id.as_deref(),
                            total,
                            _book_id,
                            "content s3 head probe failed",
                        )
                        .await
                        {
                            Ok(head) => Some(head),
                            Err(resp) => return resp,
                        }
                    };
                    let (body_head, stream) = match crate::download::s3_body_stream(
                        store.as_ref(),
                        &bucket,
                        &key,
                        lgl_s3::ByteRange::Inclusive { start, end },
                        version_id.as_deref(),
                        _book_id,
                        "content s3 get failed",
                    )
                    .await
                    {
                        Ok(v) => v,
                        Err(resp) => return resp,
                    };
                    let mime = sniff_download_mime(head.as_deref().unwrap_or(&body_head));
                    let len = end - start + 1;
                    let cr = format!("bytes {start}-{end}/{total}");
                    let out = inline_headers(mime, len, Some(cr));
                    (StatusCode::PARTIAL_CONTENT, out, Body::from_stream(stream)).into_response()
                }
            }
        }
    }
}
