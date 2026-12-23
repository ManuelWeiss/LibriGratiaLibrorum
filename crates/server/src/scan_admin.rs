//! Admin scan-lock visibility + force-release
//! (`/api/v1/admin/scans`, `/api/v1/admin/collections/{name}/scan-lock/release`).
//!
//! Separate from `scan.rs` (trigger_scan): this module is the admin
//! surface over `scanner_state`, while `scan.rs` triggers scans.
//! Keeping them apart honors the ~250-line guideline — `scan.rs`
//! stays the trigger handler, this file stays the lock admin view.
//!
//! Every route gates on `require_admin` FIRST (before any collection
//! lookup), so non-admins learn nothing: logged-out is the identical
//! 401, an authenticated non-admin is 403 `forbidden` even for an
//! unknown collection name (no existence oracle on the release
//! route). The list is one SQL join over every collection
//! (`Db::list_scan_locks`), never N+1. `locked_until` /
//! `last_outcome` are safe operational data (no paths, secrets, or
//! tokens in the DTOs).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_scan::{ScanLockDto, ScanLockReleaseResponse};
use crate::errors::{internal_error, not_found_response};
use crate::session::{authenticated_db, authenticated_writer, db_ref};
use crate::state::AppState;
use crate::users::require_admin;

fn scan_lock_dto(row: &lgl_storage::ScanLockState) -> ScanLockDto {
    ScanLockDto {
        collection: row.collection.clone(),
        generation: row.generation,
        locked_until: row.locked_until.clone(),
        lock_held: row.lock_held,
        last_outcome: row.last_outcome.clone(),
        updated_at: row.updated_at.clone(),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/admin/scans",
    tag = "admin",
    description = "List scan-lock state for every collection (admin only). One entry per collection, including collections with no `scanner_state` row (`generation: 0`, `locked_until: null`, `lock_held: false`, `last_outcome: null`, `updated_at: null`). `lock_held` uses the storage held rule (`locked_until IS NOT NULL AND locked_until >= datetime('now')`), so an expired-but-not-released lease reads as idle. An unfinished scan (e.g. a cancelled `lgl scan`) stays visible here as `lock_held: true` until released or the lease expires.",
    responses(
        (status = 200, description = "Scan-lock state for every collection", body = Vec<ScanLockDto>),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Authenticated non-admin", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn list_admin_scans(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let (ctx, db) = match authenticated_db(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_admin(&ctx) {
        return resp;
    }
    let rows = match db.list_scan_locks().await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "admin list scans failed");
            return internal_error();
        }
    };
    let items: Vec<ScanLockDto> = rows.iter().map(scan_lock_dto).collect();
    Json(items).into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/admin/collections/{name}/scan-lock/release",
    tag = "admin",
    description = "Force-release a collection's scan lock (admin only; requires write scope for bearer tokens). Sets `locked_until` to NULL and `last_outcome` to `released-by-admin` where a lock is held. Idempotent: answers 200 `{collection, released}` where `released` is whether a lock was actually held (a second release answers `released: false`). Admin is checked before the collection lookup, so a non-admin gets 403 even for an unknown name; an admin gets 404 for an unknown collection.",
    params(("name" = String, Path, description = "Collection name")),
    responses(
        (status = 200, description = "Release result", body = ScanLockReleaseResponse),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Authenticated non-admin", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown collection", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn release_admin_scan_lock(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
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
    let coll = match db.get_collection_by_name(&name).await {
        Ok(c) => c,
        Err(lgl_storage::StorageError::NotFound(_)) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "release scan lock lookup failed");
            return internal_error();
        }
    };
    let released = match db.clear_scan_lock(coll.id).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "release scan lock failed");
            return internal_error();
        }
    };
    Json(ScanLockReleaseResponse {
        collection: coll.name,
        released,
    })
    .into_response()
}
