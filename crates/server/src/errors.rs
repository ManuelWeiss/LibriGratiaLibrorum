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

/// The one 404 (invisible == nonexistent; probing cannot distinguish).
pub(crate) fn not_found_response() -> Response {
    problem(StatusCode::NOT_FOUND, "not_found", "resource not found")
}

/// Authorized but bytes missing: 503 (DB says present) — never caller-visible "not found".
pub(crate) fn file_unavailable() -> Response {
    problem(
        StatusCode::SERVICE_UNAVAILABLE,
        "file_unavailable",
        "file is temporarily unavailable",
    )
}

/// Visible but not writable (existence already revealed by detail read).
pub(crate) fn forbidden_response() -> Response {
    problem(StatusCode::FORBIDDEN, "forbidden", "not allowed")
}

/// Calibre-locked field targeted (generic detail; names no book/field).
pub(crate) fn locked_field_response() -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "locked_field",
        "field is locked and cannot be edited",
    )
}

/// Bulk edit: ≥1 book not editable (generic; names no uuid — no existence oracle).
pub(crate) fn not_editable_response() -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_editable",
        "one or more books are not editable",
    )
}

/// Scan on visible-but-not-writable collection (generic; names no collection).
pub(crate) fn not_scannable_response() -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_editable",
        "collection is not scannable by this caller",
    )
}

/// Book move rejected for access/placement (generic; names no book/file/collection).
pub(crate) fn not_movable_response() -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_editable",
        "one or more books are not movable",
    )
}

/// Unsupported `provider` (bogus never forwarded; supported list echoed honestly).
pub(crate) fn unknown_provider_response(provider: &str) -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown_provider",
        &format!("provider {provider:?} is not supported; supported values are [\"openlibrary\"]"),
    )
}

/// Provider fetch failed (generic; egress error logged server-side only).
pub(crate) fn provider_unavailable() -> Response {
    problem(
        StatusCode::BAD_GATEWAY,
        "provider_unavailable",
        "provider request failed",
    )
}

/// Move `mode` unsupported (bogus never submitted as another mode).
pub(crate) fn unsupported_mode_response(mode: &str) -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_yet_supported",
        &format!(
            "move mode {mode:?} is not yet supported; only \"transfer\", \"physical\" and \"copy\" are available"
        ),
    )
}

/// Batch shelf-add: ≥1 book not visible (generic; names no uuid).
pub(crate) fn not_addable_response() -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_addable",
        "one or more books are not addable to this shelf",
    )
}

/// State-changing routes: bearer must carry `write` scope (identical 401 otherwise).
pub(crate) fn require_write_scope(ctx: &lgl_auth::AuthnContext) -> Result<(), Response> {
    match &ctx.token_scopes {
        None => Ok(()),
        Some(scopes) if scopes.iter().any(|s| s == "write") => Ok(()),
        Some(_) => Err(unauthenticated()),
    }
}

/// Extract a query struct → uniform 400 `invalid_input`.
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

/// Extract a JSON body → uniform 400 `invalid_input`.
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

/// Unsatisfiable/unparsable range → 416 + `Content-Range: bytes */total`.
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

/// Upload > `max_upload_bytes` → 413 `payload_too_large` (distinct from 400).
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

/// SSE caps reached → `rate_limited` + `Retry-After: 5`.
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
