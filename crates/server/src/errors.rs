//!
//! Uniform RFC 9457 errors (`application/problem+json`) + pagination clamp.
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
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

pub(crate) fn parse_pagination(limit: Option<i64>, offset: Option<i64>) -> (i64, i64) {
    let limit = limit.unwrap_or(DEFAULT_BOOK_LIMIT).clamp(1, MAX_BOOK_LIMIT);
    let offset = offset.unwrap_or(0).max(0);
    (limit, offset)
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
