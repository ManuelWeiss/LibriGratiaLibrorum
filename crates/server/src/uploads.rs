//! Managed uploads (`POST /api/v1/uploads`, plan §12 item 5 /
//! §11 quarantine flow).
//!
//! Zero-trust pipeline: writer-only auth → destination is a
//! managed collection the caller writes to (invisible/nonexistent
//! is the identical 404; visible-but-not-writable is 400) →
//! stream the single multipart file into
//! `<data_dir>/quarantine/<uuid>.bin` (`O_EXCL`, fsync, size cap
//! enforced while streaming) → sniff + parse under scanner
//! `ParseLimits` → hash dedupe → no-clobber copy into the
//! destination → re-hash verify → DB transaction. The client
//! filename is used only as a sanitized display stem; the
//! on-disk name is server-chosen (`<stem>.<sniffed-ext>`).
//! Rejected uploads are never indexed (quarantine deleted, reason
//! logged for the admin). PDF is not accepted (no PDF handler);
//! DRM is rejected (400), not stubbed like a scan find.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_uploads::UploadResponse;
use crate::errors::{internal_error, payload_too_large, problem};
use crate::session::authenticated_writer;
use crate::state::AppState;

#[utoipa::path(
    post,
    path = "/api/v1/uploads",
    tag = "uploads",
    description = "Upload one ebook file (EPUB/MOBI) into a managed collection via quarantine validation. Requires a session or `write`-scoped bearer (read-only fails the identical 401). Exactly one multipart file part (`multipart/form-data`, field name ignored); the file is streamed to quarantine under the `max_upload_bytes` cap (over is 413 `payload_too_large`), sniffed by magic bytes and parsed with scanner limits (unknown/s spoofed content is 400 `invalid_input`, never indexed). The destination is the configured `uploads_collection` name when set (invisible/nonexistent is the identical 404 `not_found`, visible-but-not-writable is 400 `invalid_input`), else the first writable managed collection (alphabetical by name). The client filename is discarded except as a sanitized display stem; the stored name is server-chosen. Content-hash dedupe within the destination (no overwrite, no duplicate bytes): a repeat answers `deduplicated: true` with the existing ids.",
    request_body(content = String, description = "multipart file", content_type = "multipart/form-data"),
    responses(
        (status = 201, description = "Imported (or already present)", body = UploadResponse),
        (status = 400, description = "Invalid upload (unknown content, malformed, no writable managed destination)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Configured destination collection is invisible or nonexistent", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 413, description = "File exceeds max_upload_bytes", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn upload_book(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    multipart: Result<axum::extract::Multipart, axum::extract::multipart::MultipartRejection>,
) -> Response {
    let ctx = match authenticated_writer(&state, &headers).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let db = match crate::session::db_ref(&state) {
        Ok(db) => db.clone(),
        Err(resp) => return resp,
    };
    let coll =
        match crate::upload_import::resolve_upload_collection(&db, &ctx, &state.uploads_collection)
            .await
        {
            Ok(c) => c,
            Err(resp) => return resp,
        };
    let mut multipart = match multipart {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(error = %e, "upload multipart rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid multipart request",
            );
        }
    };
    let max_bytes = state.max_upload_bytes;
    // Collect the single file part while streaming it to
    // quarantine. Text fields are ignored; a second file part
    // rejects the request (single-file contract).
    let quarantine_dir = match crate::upload_validate::ensure_quarantine_dir(&state.data_dir) {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!(error = %e, "upload quarantine dir failed");
            return internal_error();
        }
    };
    let (qpath, mut qfile) = match crate::upload_validate::create_quarantine_file(&quarantine_dir) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "upload quarantine create failed");
            return internal_error();
        }
    };
    let cleanup = |path: &std::path::Path| {
        let _ = std::fs::remove_file(path);
    };
    let mut client_filename: Option<String> = None;
    let mut file_count: u32 = 0;
    let mut size: u64 = 0;
    loop {
        let field = match multipart.next_field().await {
            Ok(f) => f,
            Err(e) => {
                cleanup(&qpath);
                if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    return payload_too_large();
                }
                tracing::warn!(error = %e, "upload multipart stream failed");
                return problem(
                    StatusCode::BAD_REQUEST,
                    "invalid_input",
                    "invalid multipart request",
                );
            }
        };
        let Some(mut field) = field else { break };
        let is_file = field.file_name().is_some();
        if !is_file {
            continue;
        }
        file_count += 1;
        if file_count > 1 {
            cleanup(&qpath);
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "upload accepts a single file",
            );
        }
        client_filename = field.file_name().map(str::to_string);
        // Stream this one file part to quarantine. `chunk()` is
        // the axum streaming API (never `bytes()`, which would
        // buffer the whole file); our cap is enforced
        // incrementally so a 500 MiB+ file aborts at the cap
        // without unbounded memory.
        let mut total: u64 = 0;
        loop {
            let chunk = match field.chunk().await {
                Ok(c) => c,
                Err(e) => {
                    cleanup(&qpath);
                    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
                        return payload_too_large();
                    }
                    tracing::warn!(error = %e, "upload multipart chunk failed");
                    return problem(
                        StatusCode::BAD_REQUEST,
                        "invalid_input",
                        "invalid multipart request",
                    );
                }
            };
            let Some(chunk) = chunk else { break };
            total = total.saturating_add(chunk.len() as u64);
            if total > max_bytes {
                cleanup(&qpath);
                return payload_too_large();
            }
            {
                use std::io::Write as _;
                // Write via a small adapter: `File` implements
                // `Write` directly.
                if let Err(e) = qfile.write_all(&chunk) {
                    cleanup(&qpath);
                    tracing::warn!(error = %e, "upload quarantine write failed");
                    return internal_error();
                }
            }
        }
        size = total;
        // Flush + fsync before validation (quarantine durability).
        {
            use std::io::Write as _;
            if let Err(e) = qfile.flush() {
                cleanup(&qpath);
                tracing::warn!(error = %e, "upload quarantine flush failed");
                return internal_error();
            }
        }
        if let Err(e) = qfile.sync_all() {
            cleanup(&qpath);
            tracing::warn!(error = %e, "upload quarantine sync failed");
            return internal_error();
        }
    }
    drop(qfile);
    if file_count != 1 {
        cleanup(&qpath);
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "upload requires a file",
        );
    }
    if size == 0 {
        cleanup(&qpath);
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "upload file is empty",
        );
    }
    let validated = match crate::upload_validate::validate_quarantine(
        &qpath,
        size,
        &lgl_formats::ParseLimits::default(),
    ) {
        Ok(v) => v,
        Err(crate::upload_validate::ValidateError::UnknownFormat) => {
            tracing::info!(size_bytes = size, "upload rejected: unknown format");
            cleanup(&qpath);
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "unsupported or unrecognized file format",
            );
        }
        Err(crate::upload_validate::ValidateError::Invalid(reason)) => {
            tracing::info!(size_bytes = size, reason = %reason, "upload rejected: validation failed");
            cleanup(&qpath);
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "file failed validation",
            );
        }
        Err(crate::upload_validate::ValidateError::Io(reason)) => {
            tracing::warn!(error = %reason, "upload quarantine read failed");
            cleanup(&qpath);
            return internal_error();
        }
    };
    // Hash is computed inside validate; re-hash is not needed
    // (the quarantine bytes are the source of truth, the dest
    // re-hash happens in `import_validated` after the copy).
    let stem =
        crate::upload_validate::sanitize_stem(client_filename.as_deref(), &validated.content_hash);
    let actor = crate::upload_import::ImportActor {
        user_id: Some(ctx.user_id),
    };
    let outcome = match crate::upload_import::import_validated(
        &db,
        &state.data_dir,
        &coll,
        &validated,
        &stem,
        &actor,
        &state.write_factory(),
    )
    .await
    {
        Ok(o) => o,
        Err(resp) => {
            cleanup(&qpath);
            return resp;
        }
    };
    cleanup(&qpath);
    (
        StatusCode::CREATED,
        Json(UploadResponse {
            book_uuid: outcome.book_uuid,
            file_id: outcome.file_id,
            deduplicated: outcome.deduplicated,
        }),
    )
        .into_response()
}
