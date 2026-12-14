//! Per-user reading position + rating (`GET`/`PUT
//! /api/v1/books/{uuid}/progress`, Phase 4 §12 item 2).
//!
//! Storage is the existing `user_book_state` row (one per
//! user+book): the `rating` column plus the `progress_json`
//! versioned blob (see `lgl_storage::ProgressData`). GET is
//! `authenticated_user` (read scope); PUT is `authenticated_writer`
//! (write scope, same as shelves/edit — a read-scoped bearer is the
//! identical 401). Visibility reuses `visible_book_detail`:
//! invisible/nonexistent/hidden is the identical 404 (never 403),
//! and 404 outranks 400 (an invalid body on an invisible book is
//! still 404 — no validation oracle).
//!
//! PUT is a partial merge, last-writer-wins per user+book with the
//! server clock deciding: absent keys keep the stored value,
//! explicit `null` clears, a value sets. An empty `{}` returns the
//! current state without a write. `percent` is 0..=100 (KOReader
//! `percent` / Kobo `percentRead`); out-of-range is 400
//! `invalid_input` (never clamped). `rating` is 0..=10, mirroring
//! `source_rating` (`0001_initial_schema` + `edit_validate`).
//! `file_id`/`file_uuid` annotate the file read and must belong to
//! this book, else 400; the stored blob always carries both spellings
//! when annotated, so split's file-following rule works unchanged.
//! `updated_at` is always server time; repeated identical PUTs store
//! the same position (idempotent modulo the clock, which advances —
//! the documented last-writer-wins rule).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_progress::{ProgressDto, PutProgressRequest};
use crate::errors::{internal_error, json_body, not_found_response, problem};
use crate::session::{authenticated_db, authenticated_writer, db_ref};
use crate::state::AppState;

/// Display fields attached to book list/detail/search DTOs from one
/// user's stored state: `(user_rating, progress_percent,
/// progress_updated_at)`. A corrupt blob parses to no percent (fail
/// closed, see `lgl_storage::parse_progress`); the timestamp is the
/// stored server time verbatim.
pub(crate) fn progress_display_fields(
    row: Option<&lgl_storage::UserBookStateRow>,
) -> (Option<i64>, Option<f64>, Option<String>) {
    let Some(row) = row else {
        return (None, None, None);
    };
    let percent = lgl_storage::parse_progress(row.progress_json.as_deref()).percent;
    (row.rating, percent, Some(row.updated_at.clone()))
}

/// Fetch the caller's states for visible book uuids and index them
/// by uuid for the list/search/shelf display merge. Failure is
/// `None` (callers render without per-user fields on a DB error —
/// the failure is already logged; the book rows themselves are
/// still served).
pub(crate) async fn progress_by_uuid(
    db: &lgl_storage::Db,
    user_id: i64,
    book_uuids: &[String],
) -> std::collections::HashMap<String, (Option<i64>, Option<f64>, Option<String>)> {
    let mut out = std::collections::HashMap::new();
    if book_uuids.is_empty() {
        return out;
    }
    match db.user_book_states_for_uuids(user_id, book_uuids).await {
        Ok(pairs) => {
            for (uuid, row) in pairs {
                out.insert(uuid, progress_display_fields(Some(&row)));
            }
            out
        }
        Err(e) => {
            tracing::warn!(error = %e, "progress display lookup failed");
            out
        }
    }
}

fn progress_dto(book_uuid: &str, row: Option<&lgl_storage::UserBookStateRow>) -> ProgressDto {
    let (rating, _percent, updated_at) = progress_display_fields(row);
    let data = row.map_or_else(lgl_storage::ProgressData::default, |r| {
        lgl_storage::parse_progress(r.progress_json.as_deref())
    });
    ProgressDto {
        book_uuid: book_uuid.to_string(),
        file_id: data.file_id,
        file_uuid: data.file_uuid,
        cfi: data.cfi,
        page: data.page,
        percent: data.percent,
        position_hex: data.position_hex,
        rating,
        updated_at: updated_at.filter(|_| row.is_some()),
    }
}

fn invalid_progress() -> Response {
    problem(StatusCode::BAD_REQUEST, "invalid_input", "invalid progress")
}

fn check_text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

/// Range/cap validation for the values a PUT tries to set (absent and
/// explicit clears pass; the file-belongs check needs the DB and runs
/// after this, still 400). Percent is 0..=100, page 1..=100000,
/// rating 0..=10 — all rejected (never clamped) as `invalid_input`.
fn validate_ranges(req: &PutProgressRequest) -> Result<(), Response> {
    if let Some(Some(percent)) = req.percent
        && (!percent.is_finite() || !(0.0..=100.0).contains(&percent))
    {
        return Err(invalid_progress());
    }
    if let Some(Some(page)) = req.page
        && !(1..=100_000).contains(&page)
    {
        return Err(invalid_progress());
    }
    if let Some(Some(rating)) = req.rating
        && !(0..=10).contains(&rating)
    {
        return Err(invalid_progress());
    }
    if let Some(Some(cfi)) = &req.cfi
        && !check_text(cfi, 2048)
    {
        return Err(invalid_progress());
    }
    if let Some(Some(position_hex)) = &req.position_hex
        && !check_text(position_hex, 512)
    {
        return Err(invalid_progress());
    }
    if let Some(Some(file_id)) = req.file_id
        && file_id <= 0
    {
        return Err(invalid_progress());
    }
    if let Some(Some(file_uuid)) = &req.file_uuid
        && !check_text(file_uuid, 36)
    {
        return Err(invalid_progress());
    }
    Ok(())
}

#[utoipa::path(
    get,
    path = "/api/v1/books/{uuid}/progress",
    tag = "books",
    description = "The caller's reading position + rating for one visible book (Phase 4 progress sync). Storage is `user_book_state` (rating column + `progress_json` blob). `percent` is 0..=100 (KOReader `percent`, Kobo `percentRead`); `cfi` is the EPUB CFI (Kobo locator); `page` is the KOReader page; `position_hex` is an opaque hex locator verbatim; `rating` is 0..=10 mirroring `source_rating`. A never-read book is 200 with every optional field null (never 404); invisible/nonexistent/hidden uuids are the identical 404. Same session/bearer rules as every other route (no third-party auth); GET needs the read scope.",
    params(("uuid" = String, Path, description = "Book uuid")),
    responses(
        (status = 200, description = "The caller's progress for this book (empty when never read)", body = ProgressDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book not found or not visible (identical either way)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn get_progress(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
) -> Response {
    let (ctx, db) = match authenticated_db(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let visible = match db
        .visible_book_detail(ctx.user_id, ctx.is_admin(), &uuid)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "progress visibility check failed");
            return internal_error();
        }
    };
    let Some(row) = visible else {
        return not_found_response();
    };
    let state_row = match db.get_user_book_state(ctx.user_id, row.id).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "progress read failed");
            return internal_error();
        }
    };
    Json(progress_dto(&uuid, state_row.as_ref())).into_response()
}

#[utoipa::path(
    put,
    path = "/api/v1/books/{uuid}/progress",
    tag = "books",
    description = "Record the caller's reading position + rating for one visible book (Phase 4 progress sync). Partial merge, last-writer-wins per user+book on the server clock: absent keys keep the stored value, explicit null clears, a value sets; empty `{}` returns the current state without a write. `percent` is 0..=100 (KOReader `percent` / Kobo `percentRead`), `page` 1..=100000, `rating` 0..=10 (mirroring `source_rating` — never the global rating), `cfi` ≤2048 chars (Kobo locator), `position_hex` ≤512 chars opaque verbatim; any out-of-range value is 400 `invalid_input` (never clamped). `file_id`/`file_uuid` annotate the file read and must belong to this book, else 400 (both spellings are stored when annotated, so split follows the file). Invisible/nonexistent/hidden uuids are the identical 404 (outranks 400). Same session/bearer rules as every other route (no third-party auth); PUT needs the write scope (read-scoped bearer is the identical 401). `updated_at` is always server time; repeated identical PUTs store the same position.",
    params(("uuid" = String, Path, description = "Book uuid")),
    request_body = PutProgressRequest,
    responses(
        (status = 200, description = "Stored progress after the merge", body = ProgressDto),
        (status = 400, description = "Invalid progress (range, text cap, or file from another book)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book not found or not visible (identical either way)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn put_progress(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
    body: Result<Json<PutProgressRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_writer(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let req = match json_body(body, "progress body rejected") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    let visible = match db
        .visible_book_detail(ctx.user_id, ctx.is_admin(), &uuid)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "progress visibility check failed");
            return internal_error();
        }
    };
    let Some(visible) = visible else {
        return not_found_response();
    };
    if let Err(resp) = validate_ranges(&req) {
        return resp;
    }
    let existing = match db.get_user_book_state(ctx.user_id, visible.id).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "progress read failed");
            return internal_error();
        }
    };
    // Empty PUT: return the current state without a write (no row is
    // invented for a never-read book).
    if req.is_empty() {
        return Json(progress_dto(&uuid, existing.as_ref())).into_response();
    }
    // Resolve the file annotation against this book's files (any
    // status: annotation only, not a read). A clear wins over an
    // absent file key; a clear mixed with a set is 400.
    let next_file = match resolve_file(db, visible.id, &existing, &req).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let mut data = existing
        .as_ref()
        .map_or_else(lgl_storage::ProgressData::default, |r| {
            lgl_storage::parse_progress(r.progress_json.as_deref())
        });
    data.file_id = next_file.0;
    data.file_uuid = next_file.1;
    if let Some(value) = req.cfi {
        data.cfi = value.map(|s| s.trim().to_string());
    }
    if let Some(value) = req.page {
        data.page = value;
    }
    if let Some(value) = req.percent {
        data.percent = value;
    }
    if let Some(value) = req.position_hex {
        data.position_hex = value.map(|s| s.trim().to_string());
    }
    let next_rating = match req.rating {
        None => existing.as_ref().and_then(|r| r.rating),
        Some(value) => value,
    };
    let next_status = match &existing {
        Some(row) => row.status.clone(),
        None => {
            let has_position = data.file_id.is_some()
                || data.cfi.is_some()
                || data.percent.is_some()
                || data.page.is_some()
                || data.position_hex.is_some();
            if has_position {
                Some("reading".to_string())
            } else {
                None
            }
        }
    };
    let progress_json = lgl_storage::progress_to_json(&data);
    let stored = match db
        .put_user_book_state(
            ctx.user_id,
            visible.id,
            next_status.as_deref(),
            next_rating,
            progress_json.as_deref(),
        )
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "progress write failed");
            return internal_error();
        }
    };
    Json(progress_dto(&uuid, Some(&stored))).into_response()
}

/// Resolve the `file_id`/`file_uuid` annotation for a PUT into the
/// stored `(file_id, file_uuid)` pair. Absent keys keep the existing
/// pair; an explicit clear on either key clears the pair (a clear
/// mixed with a set is 400); a set names a file of this book (else
/// 400) and the pair is stored in both spellings.
async fn resolve_file(
    db: &lgl_storage::Db,
    book_id: i64,
    existing: &Option<lgl_storage::UserBookStateRow>,
    req: &PutProgressRequest,
) -> Result<(Option<i64>, Option<String>), Response> {
    let file_id_set = req.file_id.flatten();
    let file_uuid_set = req
        .file_uuid
        .as_ref()
        .and_then(|inner| inner.as_ref())
        .map(|s| s.trim().to_string());
    let clear = matches!(req.file_id, Some(None)) || matches!(req.file_uuid, Some(None));
    if clear {
        if file_id_set.is_some() || file_uuid_set.is_some() {
            return Err(invalid_progress());
        }
        return Ok((None, None));
    }
    if req.file_id.is_none() && req.file_uuid.is_none() {
        let old = existing
            .as_ref()
            .map_or_else(lgl_storage::ProgressData::default, |r| {
                lgl_storage::parse_progress(r.progress_json.as_deref())
            });
        return Ok((old.file_id, old.file_uuid));
    }
    // At least one spelling is a set (both-absent handled above;
    // clear handled above).
    let files = match db.list_book_files(book_id).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "progress file lookup failed");
            return Err(internal_error());
        }
    };
    let by_id = files.iter().find(|f| Some(f.id) == file_id_set);
    let by_uuid = file_uuid_set
        .as_ref()
        .and_then(|u| files.iter().find(|f| &f.uuid == u));
    match (file_id_set, file_uuid_set) {
        (Some(_), Some(_)) if by_id.map(|f| f.id) != by_uuid.map(|f| f.id) => {
            return Err(invalid_progress());
        }
        _ => {}
    }
    let found = by_id.or(by_uuid);
    let Some(file) = found else {
        return Err(invalid_progress());
    };
    Ok((Some(file.id), Some(file.uuid.clone())))
}
