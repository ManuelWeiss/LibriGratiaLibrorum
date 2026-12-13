//! Admin-only job visibility + cancel (`/api/v1/admin/jobs`).
//!
//! Admin-only for now: `JobRow` carries no initiator column, so the
//! plan section 7 rule ("admin, or initiator for own jobs") cannot be
//! enforced without an `initiator_user_id` migration — that scoping is a
//! defined follow-up, not something this slice approximates.
//! Every route follows the users-admin pattern: logged-out is the
//! identical 401, an authenticated non-admin is 403 `forbidden`.
//!
//! Cancel is idempotent by design: it always answers 200 with the
//! job's *current* state, even when the job already finished (or is
//! `running`, which storage does not transition). An error would force
//! clients to retry a harmless no-op and would distinguish "just
//! cancelled" from "already finished" for no benefit; the current state
//! is the only information the caller needs.
//!
//! State strings are the storage layer's (`crates/storage/src/job_queue.rs`):
//! `queued`, `running`, `done`, `dead`, `cancelled`. There is no
//! `leased` state (a claimed job is `running` with a `lease_until`)
//! and storage never writes `failed` (it writes `dead`).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_jobs::JobDto;
use crate::errors::{internal_error, not_found_response};
use crate::session::{authenticated_db, authenticated_writer, db_ref};
use crate::state::AppState;
use crate::users::require_admin;

/// List page size: the newest 100 jobs.
const JOB_LIST_LIMIT: i64 = 100;

/// Parse the payload summary exposed as `JobDto::summary`: the
/// collection name for scan jobs, a human-readable move summary for
/// `move_files` jobs (mode, destination, book count — the per-file
/// outcome of a failed move lands in the job's `error`, visible in
/// the same DTO), `None` for everything else (missing, undecodable,
/// or non-string payload). Deliberately never falls back
/// to the raw `payload_json` (see `dto_jobs` module docs).
fn job_summary(kind: &str, payload_json: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(payload_json).ok()?;
    match kind {
        "scan_collection" => value
            .get("collection")
            .and_then(|c| c.as_str())
            .map(str::to_string),
        "move_files" => {
            let mode = value.get("mode").and_then(|m| m.as_str())?;
            let dest = value.get("dest_collection").and_then(|c| c.as_str())?;
            let n = value
                .get("book_uuids")
                .and_then(|b| b.as_array())
                .map_or(0, Vec::len);
            Some(format!("move {mode} -> {dest} ({n} book(s))"))
        }
        _ => None,
    }
}

fn job_dto(row: &lgl_storage::JobRow) -> JobDto {
    JobDto {
        id: row.id,
        kind: row.kind.clone(),
        state: row.state.clone(),
        attempts: row.attempts,
        max_attempts: row.max_attempts,
        error: row.error.clone(),
        run_after: row.run_after.clone(),
        lease_until: row.lease_until.clone(),
        worker_claim: row.worker_claim.clone(),
        created: row.created_at.clone(),
        started_at: row.started_at.clone(),
        finished_at: row.finished_at.clone(),
        summary: job_summary(&row.kind, &row.payload_json),
    }
}

/// A non-numeric id can never name a job: the identical 404 (the
/// `download.rs` `file_id` precedent), never a distinct 400.
fn parse_job_id(raw: &str) -> Result<i64, Response> {
    raw.parse::<i64>().map_err(|_| not_found_response())
}

async fn get_job_or_404(
    db: &lgl_storage::Db,
    id: i64,
    log: &'static str,
) -> Result<lgl_storage::JobRow, Response> {
    match db.get_job(id).await {
        Ok(row) => Ok(row),
        Err(lgl_storage::StorageError::NotFound(_)) => Err(not_found_response()),
        Err(e) => {
            tracing::warn!(error = %e, "{}", log);
            Err(internal_error())
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/admin/jobs",
    tag = "admin",
    description = "List jobs, newest first (admin only). Reads at most 100 jobs via the storage layer, which orders newest-first in SQL (`ORDER BY id DESC`). Each entry carries id/kind/state/attempts/max_attempts/error/run_after/lease_until/worker_claim/created/started_at/finished_at plus a parsed `summary` (the collection name for scan jobs) — never the raw payload.",
    responses(
        (status = 200, description = "Jobs, newest first", body = Vec<JobDto>),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Authenticated non-admin", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn list_admin_jobs(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let (ctx, db) = match authenticated_db(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_admin(&ctx) {
        return resp;
    }
    let mut rows = match db.list_jobs_newest(JOB_LIST_LIMIT).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "admin list jobs failed");
            return internal_error();
        }
    };
    // Newest-first is enforced in SQL (`ORDER BY id DESC` in
    // `list_jobs_newest`); the truncate is only a belt-and-braces cap
    // in case the storage limit is ever raised, not the paging
    // mechanism (paging a priority-ordered window and re-sorting it
    // here would drop the newest jobs once >100 exist).
    rows.truncate(JOB_LIST_LIMIT as usize);
    let items: Vec<JobDto> = rows.iter().map(job_dto).collect();
    Json(items).into_response()
}

#[utoipa::path(
    get,
    path = "/api/v1/admin/jobs/{id}",
    tag = "admin",
    description = "One job (admin only). An unknown or non-numeric id is the identical 404.",
    params(("id" = i64, Path, description = "Job id")),
    responses(
        (status = 200, description = "The job", body = JobDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Authenticated non-admin", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown job id", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn get_admin_job(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw_id): Path<String>,
) -> Response {
    let (ctx, db) = match authenticated_db(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_admin(&ctx) {
        return resp;
    }
    let id = match parse_job_id(&raw_id) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    match get_job_or_404(&db, id, "admin get job lookup failed").await {
        Ok(row) => Json(job_dto(&row)).into_response(),
        Err(resp) => resp,
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/admin/jobs/{id}/cancel",
    tag = "admin",
    description = "Cancel a job (admin only). Idempotent: always 200 with the job's current state, even if already finished (storage only transitions queued to cancelled, so a running/finished job is returned unchanged). An unknown or non-numeric id is the identical 404.",
    params(("id" = i64, Path, description = "Job id")),
    responses(
        (status = 200, description = "The job with its current state", body = JobDto),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Authenticated non-admin", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown job id", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn cancel_admin_job(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw_id): Path<String>,
) -> Response {
    let ctx = match authenticated_writer(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_admin(&ctx) {
        return resp;
    }
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    let id = match parse_job_id(&raw_id) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    // Pre-read so an unknown id is the identical 404 (not a 200 no-op).
    if let Err(resp) = get_job_or_404(db, id, "admin cancel job lookup failed").await {
        return resp;
    }
    if let Err(e) = db.cancel_job(id).await {
        tracing::warn!(error = %e, "admin cancel job failed");
        return internal_error();
    }
    // Re-read for the current state (queued becomes cancelled; anything
    // else is returned unchanged) — always 200, see module docs.
    match get_job_or_404(db, id, "admin cancel job re-read failed").await {
        Ok(row) => Json(job_dto(&row)).into_response(),
        Err(resp) => resp,
    }
}
