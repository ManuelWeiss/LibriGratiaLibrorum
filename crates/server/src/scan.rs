//! Collection scan (`POST /api/v1/collections/{name}/scan`).
//!
//! `mode=inline` (default): scan in the request handler, `200` +
//! counts. `mode=enqueue`: enqueue a `scan_collection` job and answer
//! `202 {id, state}`; re-enqueueing a pending scan returns the SAME
//! job (idempotency key, never a duplicate, first-enqueuer initiator
//! kept). The background worker executes it; callers poll the job.
//!
//! Both modes share one auth matrix, checked before mode dispatch:
//! invisible/nonexistent is the identical 404, visible without write
//! is 422 `not_editable`, unauthenticated is 401. An unknown `mode` is
//! 400 only for an already-authorized caller (a bogus mode cannot
//! probe auth state). Scan options mirror the CLI's `scan_inline`.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_scan::{ScanEnqueueResponse, ScanQuery, ScanResponse};
use crate::errors::{
    internal_error, not_found_response, not_scannable_response, problem, query_params,
};
use crate::session::authenticated_db;
use crate::state::AppState;

#[utoipa::path(
    post,
    path = "/api/v1/collections/{name}/scan",
    tag = "collections",
    description = "Rescan one collection by name. Default (`mode=inline`, or no `mode`) runs the scan inline and answers 200 with the counts report. `mode=enqueue` enqueues a `scan_collection` job (idempotent per collection: re-enqueueing a pending scan returns the same job, never a duplicate) and answers 202 `{id, state}` whether the job is new or existing; the server background worker executes it. Any other `mode` is 400 `invalid_input`. Requires write access to the collection: an invisible or nonexistent collection is the identical 404 `not_found`, a visible collection without write is 422 `not_editable` (generic detail, no oracle). The scan uses the CLI `scan_inline` options (shallow scan, cache under the server data dir).",
    params(("name" = String, Path, description = "Collection name"), ("mode" = Option<String>, Query, description = "Scan mode: `inline` (default) or `enqueue`")),
    responses(
        (status = 200, description = "Inline scan completed; counts returned", body = ScanResponse),
        (status = 202, description = "Scan enqueued (new or existing job); poll the job by id", body = ScanEnqueueResponse),
        (status = 400, description = "Invalid scan mode", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Collection is invisible or nonexistent", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "A scan already holds this collection's lock (inline mode only)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Collection is visible but not writable by the caller", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn trigger_scan(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
    query: Result<Query<ScanQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let (ctx, db) = match authenticated_db(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let coll = match db.get_collection_by_name(&name).await {
        Ok(c) => c,
        Err(lgl_storage::StorageError::NotFound(_)) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "scan collection lookup failed");
            return internal_error();
        }
    };
    // SQL-backed authz (`can_write_collection` over `collection_access`);
    // read first so invisible answers the identical 404 as nonexistent.
    let authz = lgl_auth::DbAuthz::new(db.clone());
    let can_read = match authz.can_read_collection(&ctx, coll.id).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "scan read check failed");
            return internal_error();
        }
    };
    if !can_read {
        return not_found_response();
    }
    let can_write = match authz.can_write_collection(&ctx, coll.id).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "scan write check failed");
            return internal_error();
        }
    };
    if !can_write {
        return not_scannable_response();
    }
    // Mode validated after the auth matrix, so a bogus mode cannot probe auth state.
    let params = match query_params(query, "scan mode rejected", "invalid scan mode") {
        Ok(params) => params,
        Err(resp) => return resp,
    };
    match params.mode.as_deref() {
        None | Some("inline") => {}
        Some("enqueue") => {
            let key = lgl_jobs::idempotency_key(lgl_jobs::JobKind::ScanCollection, &name);
            let payload = serde_json::json!({"collection": name, "deep": false}).to_string();
            let job = match db
                .enqueue_job(
                    "scan_collection",
                    &key,
                    &payload,
                    0,
                    3,
                    0,
                    Some(ctx.user_id),
                )
                .await
            {
                Ok(job) => job,
                Err(e) => {
                    tracing::warn!(error = %e, "scan enqueue failed");
                    return internal_error();
                }
            };
            return (
                StatusCode::ACCEPTED,
                Json(ScanEnqueueResponse {
                    id: job.id,
                    state: job.state,
                }),
            )
                .into_response();
        }
        Some(_) => {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid scan mode",
            );
        }
    }
    #[allow(unused_mut)]
    let mut opts = lgl_scanner::ScanOptions {
        deep: false,
        cache_dir: state.data_dir.join("cache"),
        embedder: state.embedder.clone(),
        ..Default::default()
    };
    // S3 store via the read-path factory; a resolution failure is 500,
    // never a scan with no store.
    #[cfg(feature = "s3")]
    if coll.backend == "s3" {
        match state
            .object_store_for(coll.s3_region.as_deref(), coll.s3_endpoint.as_deref())
            .await
        {
            Ok(store) => opts.s3_store = Some(store),
            Err(e) => {
                tracing::warn!(error = %e, "scan store resolution failed");
                return internal_error();
            }
        }
    }
    let rep = match lgl_scanner::scan_collection(&db, &name, &opts).await {
        Ok(rep) => rep,
        Err(lgl_scanner::ScanError::LockHeld(msg)) => {
            // Lock contention is 409 `conflict` (scanner message as detail);
            // every other scan error stays 500.
            let detail = lgl_scanner::ScanError::LockHeld(msg).to_string();
            return problem(StatusCode::CONFLICT, "conflict", &detail);
        }
        Err(e) => {
            tracing::warn!(error = %e, "inline scan failed");
            return internal_error();
        }
    };
    Json(ScanResponse {
        added: rep.added,
        updated: rep.updated,
        moved: rep.moved,
        restored: rep.restored,
        missing: rep.missing,
        generation: rep.generation,
        outcome: rep.outcome.as_str().to_string(),
    })
    .into_response()
}
