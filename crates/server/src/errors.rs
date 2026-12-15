//!
//! Uniform RFC 9457 errors (`application/problem+json`) + pagination clamp.
use axum::extract::Query;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use lgl_api::{ApiError, ProblemDetails};

pub(crate) const DEFAULT_BOOK_LIMIT: i64 = 50;
pub(crate) const MAX_BOOK_LIMIT: i64 = 200;

fn problem_response(status: StatusCode, problem: ProblemDetails) -> Response {
    let body = serde_json::to_vec(&problem).unwrap_or_else(|_| b"{}".to_vec());
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    (status, headers, body).into_response()
}

pub(crate) fn problem(status: StatusCode, code: &str, message: &str) -> Response {
    let err = ApiError::new(code, message);
    problem_response(status, err.to_problem_details(status.as_u16()))
}

pub(crate) fn unauthenticated() -> Response {
    problem(
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
        "authentication required",
    )
}

/// The one 404 every invisible-or-nonexistent object answers with:
/// book detail, download, and cover are byte-identical, so probing an
/// id cannot tell "exists but not yours" from "does not exist".
pub(crate) fn not_found_response() -> Response {
    problem(StatusCode::NOT_FOUND, "not_found", "resource not found")
}

/// Authorized, but the bytes are not there (missing on disk / unreadable
/// collection root / corrupt cache entry). 503 (not 404): the database
/// authoritatively says the object is present, so its absence is a
/// server-side inconsistency, never a caller-visible "not found".
pub(crate) fn file_unavailable() -> Response {
    problem(
        StatusCode::SERVICE_UNAVAILABLE,
        "file_unavailable",
        "file is temporarily unavailable",
    )
}

/// Visible to the caller but not writable by them (read-only access).
/// Book existence is already authorized to be revealed by the detail
/// read, so 403 here leaks nothing the caller cannot already see.
pub(crate) fn forbidden_response() -> Response {
    problem(StatusCode::FORBIDDEN, "forbidden", "not allowed")
}

/// A Calibre-locked field was targeted by an edit. The detail is
/// generic (it names no book and no field) in both single and bulk
/// edits, so the response cannot be used to probe locked fields of
/// books the caller cannot edit.
pub(crate) fn locked_field_response() -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "locked_field",
        "field is locked and cannot be edited",
    )
}

/// Bulk edit rejected because at least one listed book is not editable
/// by the caller (invisible, nonexistent, hidden, or not writable).
/// Generic detail: it never identifies which uuid failed, so a batch
/// cannot be used as an existence oracle for invisible books.
pub(crate) fn not_editable_response() -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_editable",
        "one or more books are not editable",
    )
}

/// Collection scan rejected because the collection is visible but not
/// writable by the caller. Generic detail following the bulk-edit
/// [`not_editable_response`] precedent: it names no collection, so a
/// scan attempt cannot be used as an oracle for collections the caller
/// cannot write to (invisible collections are the identical 404).
pub(crate) fn not_scannable_response() -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_editable",
        "collection is not scannable by this caller",
    )
}

/// Book move rejected: a listed book is visible but the caller lacks
/// the required access (read on a source collection — or write on the
/// destination) for it, or a file is not verifiably under the
/// destination root. Generic detail following [`not_editable_response`]:
/// it names no book, file, or collection, so a move attempt cannot be
/// used as an existence oracle for invisible books.
pub(crate) fn not_movable_response() -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_editable",
        "one or more books are not movable",
    )
}

/// `?provider=` names an unsupported metadata provider. A bogus value
/// is never silently submitted to another provider, so the supported
/// list is answered honestly here (the extension point for future
/// providers, never 404). The detail names the value the caller sent
/// (caller-supplied, not a secret) plus the supported list.
pub(crate) fn unknown_provider_response(provider: &str) -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown_provider",
        &format!("provider {provider:?} is not supported; supported values are [\"openlibrary\"]"),
    )
}

/// The provider fetch failed (DNS/timeout/TLS/non-2xx/over-cap through
/// the egress guard). Generic detail: the egress error (which may carry
/// a redirect location or resolved address) is logged server-side,
/// never echoed to the caller.
pub(crate) fn provider_unavailable() -> Response {
    problem(
        StatusCode::BAD_GATEWAY,
        "provider_unavailable",
        "provider request failed",
    )
}

/// Move `mode` is not one of `"transfer"`, `"physical"`, `"copy"`
/// (plan §2.2). A bogus mode is never silently submitted as another
/// one, so the available modes are answered honestly here. The
/// detail names the mode the caller sent (caller-supplied, not a
/// secret).
pub(crate) fn unsupported_mode_response(mode: &str) -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_yet_supported",
        &format!(
            "move mode {mode:?} is not yet supported; only \"transfer\", \"physical\" and \"copy\" are available"
        ),
    )
}

/// Batch shelf-add rejected because at least one listed book is not
/// visible to the caller (invisible, nonexistent, or hidden). Generic
/// detail: it never identifies which uuid failed, so a batch cannot be
/// used as an existence oracle — the same rule as
/// [`not_editable_response`] for bulk edits. The shelf itself is still
/// the identical 404 for foreign/nonexistent uuids.
pub(crate) fn not_addable_response() -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_addable",
        "one or more books are not addable to this shelf",
    )
}

/// State-changing routes: a presented bearer token must carry the
/// `write` scope (sessions carry full rights). Fails with the identical
/// 401 as every other token failure, never a distinct write error.
pub(crate) fn require_write_scope(ctx: &lgl_auth::AuthnContext) -> Result<(), Response> {
    match &ctx.token_scopes {
        None => Ok(()),
        Some(scopes) if scopes.iter().any(|s| s == "write") => Ok(()),
        Some(_) => Err(unauthenticated()),
    }
}

/// Extract a query parameter struct, mapping an extractor rejection to
/// the uniform 400 `invalid_input` (same shape for every paginated
/// listing; `log` is the `tracing::warn!` message, `message` the
/// generic 400 detail).
pub(crate) fn query_params<Q>(
    query: Result<Query<Q>, axum::extract::rejection::QueryRejection>,
    log: &'static str,
    message: &'static str,
) -> Result<Q, Response> {
    match query {
        Ok(q) => Ok(q.0),
        Err(e) => {
            tracing::warn!(error = %e, "{}", log);
            Err(problem(StatusCode::BAD_REQUEST, "invalid_input", message))
        }
    }
}

/// Extract a JSON request body, mapping an extractor rejection to the
/// uniform 400 `invalid_input` (`log` is the warn message).
pub(crate) fn json_body<T>(
    body: Result<axum::Json<T>, axum::extract::rejection::JsonRejection>,
    log: &'static str,
) -> Result<T, Response> {
    match body {
        Ok(v) => Ok(v.0),
        Err(e) => {
            tracing::warn!(error = %e, "{}", log);
            Err(problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            ))
        }
    }
}

pub(crate) fn parse_pagination(limit: Option<i64>, offset: Option<i64>) -> (i64, i64) {
    let limit = limit.unwrap_or(DEFAULT_BOOK_LIMIT).clamp(1, MAX_BOOK_LIMIT);
    let offset = offset.unwrap_or(0).max(0);
    (limit, offset)
}

/// Unsatisfiable or unparsable single byte-range on the inline
/// content endpoint (plan §12, slice 2). 416 carrying
/// `Content-Range: bytes */total` plus `Accept-Ranges: bytes`, so a
/// client can learn the size and retry without a range. The
/// `problem+json` body follows the uniform shape (title
/// `range_not_satisfiable`); the total is a length, not a secret.
pub(crate) fn range_not_satisfiable(total: u64) -> Response {
    let mut resp = problem(
        StatusCode::RANGE_NOT_SATISFIABLE,
        "range_not_satisfiable",
        "requested range is invalid or unsatisfiable",
    );
    let headers = resp.headers_mut();
    headers.insert(
        HeaderName::from_static("content-range"),
        HeaderValue::from_str(&format!("bytes */{total}")).expect("content-range is numeric"),
    );
    headers.insert(
        HeaderName::from_static("accept-ranges"),
        HeaderValue::from_static("bytes"),
    );
    resp
}

/// Uploaded file exceeds the configured `max_upload_bytes` cap
/// (plan §12 item 5). Distinct from the uniform 400 `invalid_input`
/// so clients can tell "too big, do not retry as-is" from "bad
/// content" without probing sizes.
pub(crate) fn payload_too_large() -> Response {
    problem(
        StatusCode::PAYLOAD_TOO_LARGE,
        "payload_too_large",
        "upload exceeds the maximum size",
    )
}

pub(crate) fn db_unavailable() -> Response {
    problem(
        StatusCode::SERVICE_UNAVAILABLE,
        "database_unavailable",
        "database is not ready",
    )
}

pub(crate) fn internal_error() -> Response {
    problem(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "internal error",
    )
}

/// SSE connection caps reached (global / per-user live streams): the
/// existing `rate_limited` problem shape plus `Retry-After: 5`, so
/// clients back off instead of reconnect-looping into 429s.
pub(crate) fn sse_capacity_response() -> Response {
    let mut resp = problem(
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
        "too many event streams, try again later",
    );
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
    resp
}
