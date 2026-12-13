//! Inline collection scan (`POST /api/v1/collections/{name}/scan`).
//!
//! The scan runs **inline in the request handler** (no worker runs in
//! the server yet, so an enqueue endpoint would queue work nothing
//! executes). This blocks the request for the duration of the scan —
//! fine for small libraries; a server-side worker is a later slice.
//! Scan options mirror the CLI's `scan_inline` (shallow, non-deep scan
//! with `cache_dir = <data_dir>/cache`).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_scan::ScanResponse;
use crate::errors::{internal_error, not_found_response, not_scannable_response};
use crate::session::authenticated_db;
use crate::state::AppState;

#[utoipa::path(
    post,
    path = "/api/v1/collections/{name}/scan",
    tag = "collections",
    description = "Rescan one collection by name, inline in the request handler (no worker runs in the server yet, so the scan blocks this request; fine for small libraries, a server-side worker is a later slice). Requires write access to the collection: an invisible or nonexistent collection is the identical 404 `not_found`, a visible collection without write is 422 `not_editable` (generic detail, no oracle). The scan uses the CLI `scan_inline` options (shallow scan, cache under the server data dir).",
    params(("name" = String, Path, description = "Collection name")),
    responses(
        (status = 200, description = "Scan completed; counts returned", body = ScanResponse),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Collection is invisible or nonexistent", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Collection is visible but not writable by the caller", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn trigger_scan(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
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
    // Same write-enforcement helper the auth layer uses everywhere
    // (`lgl_auth::DbAuthz::can_write_collection`, backed by
    // `DbAuthz::access_allows` over `collection_access`); no new check
    // is invented here. Read is checked first so an invisible
    // collection answers the identical 404 as a nonexistent one.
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
    let opts = lgl_scanner::ScanOptions {
        deep: false,
        cache_dir: state.data_dir.join("cache"),
        ..Default::default()
    };
    let rep = match lgl_scanner::scan_collection(&db, &name, &opts).await {
        Ok(rep) => rep,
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
