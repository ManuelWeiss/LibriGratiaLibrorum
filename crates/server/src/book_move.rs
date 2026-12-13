//! Book move (`POST /api/v1/books/move`).
//!
//! Reference transfer only (plan §2.2): whole books to
//! `dest_collection` (a collection name, like scan), no bytes copied.
//! The request answers `202 {job_id, state}` and the queued
//! `move_files` job does the verify+commit (the server background
//! worker in `crate::worker`; the CLI worker takes kinds from args
//! and is untouched). All validation is up front and all-or-nothing:
//! a reject enqueues nothing and writes nothing.
//!
//! Auth matrix (checks run in this order, the mode last — the same
//! precedence as `crate::scan`, so a bogus mode cannot probe auth):
//! logged-out 401 / invisible-or-nonexistent book or collection 404
//! (byte-identical, never 403) / missing read on a source collection
//! or missing write on the destination 422 `not_editable` (generic,
//! bulk-edit precedent: never names the failing book) / unknown mode
//! 422 `not_yet_supported` ("physical"/"copy" are later slices).
//! The per-collection helpers are `DbAuthz::can_read_collection` /
//! `can_write_collection` (SQL over `collection_access`), plus
//! `Db::visible_book_detail` for the book-side 404.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_edit::{MoveRequest, MoveResponse};
use crate::errors::{
    internal_error, json_body, not_found_response, not_movable_response, problem,
    unsupported_mode_response,
};
use crate::session::{authenticated_writer, db_ref};
use crate::state::AppState;
use crate::transfer::{LoadedBook, TransferReject, plan_transfer};

/// Hard cap for `POST /api/v1/books/move` (bulk-edit precedent:
/// all-or-nothing per-object checks bound the batch; bigger ones are
/// 400 `invalid_input`).
const MAX_MOVE_BOOKS: usize = 100;

#[utoipa::path(
    post,
    path = "/api/v1/books/move",
    tag = "books",
    description = "Queue a reference transfer of whole books to another collection (plan §2.2): no bytes are copied; each present file must verifiably still exist under the destination collection's root (overlapping/nested roots — the way books leave readonly collections). The request is 202 `{job_id, state}`; one `move_files` job verifies and re-homes every present file in a single transaction (missing files stay, split precedent), joining an existing destination book on exact content-hash match instead of duplicating bytes. The transferred rows carry a marker history so the source scan never resurrects them. `mode` must be exactly `transfer` (physical move/copy come later: any other value is 422 `not_yet_supported`, the documented roadmap). Invisible and nonexistent books or collections are the identical 404; missing read on a source or write on the destination is the generic 422 (no oracle, bulk-edit precedent); whole request rejected with zero writes on any failure. Max 100 book uuids (else 400; deduplicated).",
    request_body = MoveRequest,
    responses(
        (status = 202, description = "Transfer queued (one `move_files` job); poll the job by id", body = MoveResponse),
        (status = 400, description = "Empty/oversized batch or malformed body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book or destination collection is invisible or nonexistent", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Not movable (source unreadable, destination not writable, unknown mode, or file not under the destination root) — nothing enqueued, zero writes", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn move_books(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<MoveRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_writer(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let req = match json_body(body, "move body rejected") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if req.book_uuids.is_empty() || req.book_uuids.len() > MAX_MOVE_BOOKS {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "book_uuids must contain between 1 and 100 entries",
        );
    }
    if req.book_uuids.iter().any(|u| u.trim().is_empty()) {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "book_uuids must all be non-empty",
        );
    }
    // De-duplicate, preserving first-seen order.
    let mut seen = std::collections::HashSet::new();
    let mut uuids: Vec<String> = Vec::new();
    for u in &req.book_uuids {
        if seen.insert(u.clone()) {
            uuids.push(u.clone());
        }
    }
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    // Destination first (scan precedent): invisible == nonexistent
    // (identical 404), visible without write is the generic 422.
    let dest = match db.get_collection_by_name(&req.dest_collection).await {
        Ok(c) => c,
        Err(lgl_storage::StorageError::NotFound(_)) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "move destination lookup failed");
            return internal_error();
        }
    };
    let authz = lgl_auth::DbAuthz::new(db.clone());
    let can_read = match authz.can_read_collection(&ctx, dest.id).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "move read check failed");
            return internal_error();
        }
    };
    if !can_read {
        return not_found_response();
    }
    // Phase 1 (404 dominates): every listed book must be visible
    // (invisible == nonexistent, identical 404). Only then do the
    // 422s apply (missing write on the destination, missing read on
    // a source) so an invisible book never answers 422.
    let mut loaded: Vec<LoadedBook> = Vec::with_capacity(uuids.len());
    for uuid in &uuids {
        let visible = match db
            .visible_book_detail(ctx.user_id, ctx.is_admin(), uuid)
            .await
        {
            Ok(Some(v)) => v,
            Ok(None) => return not_found_response(),
            Err(e) => {
                tracing::warn!(error = %e, "move visibility check failed");
                return internal_error();
            }
        };
        let _ = visible;
        let raw = match db.get_book_by_uuid(uuid).await {
            Ok(r) => r,
            Err(_) => return not_found_response(),
        };
        let files = match db.list_book_files(raw.id).await {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(error = %e, "move file list failed");
                return internal_error();
            }
        };
        loaded.push(LoadedBook { book: raw, files });
    }
    // Phase 2 (422, generic): write on the destination + read on
    // every collection holding a present file (else the whole
    // request fails with zero writes, never naming the failing side).
    let can_write = match authz.can_write_collection(&ctx, dest.id).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "move write check failed");
            return internal_error();
        }
    };
    if !can_write {
        return not_movable_response();
    }
    for loaded_book in &loaded {
        for file in loaded_book.files.iter().filter(|f| f.status == "present") {
            let can_read = match authz.can_read_collection(&ctx, file.collection_id).await {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!(error = %e, "move source read check failed");
                    return internal_error();
                }
            };
            if !can_read {
                return not_movable_response();
            }
        }
    }
    // Mode is validated only after the 401/404/422 matrix above, so
    // the auth answers are identical for every mode (and a bogus mode
    // cannot probe auth state). Physical/copy are later slices: any
    // other value is answered with the roadmap, never submitted as a
    // transfer.
    if req.mode != "transfer" {
        return unsupported_mode_response(&req.mode);
    }
    // Phase 2: path math + destination verification (all-or-nothing).
    // Every planning failure is the generic not-movable (never ships
    // file/collection detail); storage failures are 500.
    match plan_transfer(db, &dest, &loaded).await {
        Ok(_) => {}
        Err(TransferReject::Storage(e)) => {
            tracing::warn!(error = %e, "move planning read failed");
            return internal_error();
        }
        Err(TransferReject::Io(e)) => {
            tracing::warn!(error = %e, "move verification I/O failed");
            return internal_error();
        }
        Err(TransferReject::NotMovable(m)) => {
            tracing::warn!(reason = %m, "move not feasible");
            return not_movable_response();
        }
    }
    // Phase 3: one job per request (its own idempotency key) and the
    // 202; the job re-resolves and applies (verify-then-commit).
    let key = lgl_jobs::idempotency_key(lgl_jobs::JobKind::MoveFiles, &lgl_storage::new_uuid());
    let payload = serde_json::json!({
        "mode": req.mode,
        "dest_collection": req.dest_collection,
        "book_uuids": uuids,
        "by_user_id": ctx.user_id,
    })
    .to_string();
    let job = match db.enqueue_job("move_files", &key, &payload, 0, 3, 0).await {
        Ok(job) => job,
        Err(e) => {
            tracing::warn!(error = %e, "move enqueue failed");
            return internal_error();
        }
    };
    (
        StatusCode::ACCEPTED,
        Json(MoveResponse {
            job_id: job.id,
            state: job.state,
        }),
    )
        .into_response()
}
