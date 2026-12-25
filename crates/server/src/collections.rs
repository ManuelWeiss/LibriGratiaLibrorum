//! Visible-collections list + private-collection creation +
//! unregister (delete).
//!
//! Create (`POST /api/v1/collections`, plan §2.1/§14.5): any
//! authenticated user may create a private collection under
//! admin-configured `allowed_roots`; admins may use a free-form
//! absolute path. Owner = creator (write). With `backend: "s3"` the
//! caller instead registers a bucket + key prefix (ADR-0004 D3);
//! s3 creation is ADMIN-ONLY (`allowed_roots` is filesystem-only and
//! s3 needs credentials the caller must not supply) and performs no
//! S3 I/O — it only validates and stores the location.
//!
//! Unregister (`DELETE /api/v1/collections/{name}`): owner or admin
//! only. Unregisters the collection row + `collection_access` rows
//! and cascade-deletes ONLY orphan rows (books whose files live
//! only in this collection). Files on disk are never touched — not
//! even for managed collections — and shelf rows stay (an emptied
//! shelf is a valid empty shelf). See `Db::delete_collection` for
//! the cascade and the `outbox`/`jobs` history decision.
//!
//! Validation order (before any FS access where possible):
//! auth (401) -> JSON shape (400 unknown fields) -> name/backend/
//! mode + location bounds (400) -> duplicate name fast-path (409) ->
//! for s3: admin-only (403); for local, allowlist policy for
//! non-admins (403) -> local only: descriptor-relative FS existence
//! check (422). The stored `root_path` is the lexically normalized
//! absolute path (trimmed); user input is never canonicalized-then-
//! opened for validation. S3 rows store `root_path = NULL`
//! (migration 0012), never a display string.
//!
//! FS method (collfs rules): existence/is-dir is checked by opening
//! the root descriptor-relative via `lgl_collfs::open_collection`
//! (Linux `openat(NOFOLLOW|DIRECTORY)` against the root fd, so a
//! symlink root is rejected). Configured `allowed_roots` entries
//! are trusted config; candidate containment is a lexical
//! component-prefix check on lexically normalized paths (no
//! canonicalization of user input), so `..` escapes normalize
//! outside the root and fail closed to 403 before any FS access.
//! The s3 branch skips both the allowlist and the existence check
//! (there is no local directory to open).

use std::path::{Component, Path, PathBuf};

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_auth::CollectionDto;
use crate::dto_collections::CreateCollectionRequest;
use crate::errors::{forbidden_response, internal_error, json_body, not_found_response, problem};
use crate::session::{authenticated_db, authenticated_writer, authenticated_writer_db, db_ref};
use crate::state::AppState;

/// Lexically normalize an absolute path without touching the FS:
/// `CurDir` is skipped, `ParentDir` pops, `RootDir` is preserved.
/// Returns `None` for a non-absolute path or a trailing `..` that
/// would climb above the filesystem root.
fn normalize_absolute(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                if out.pop() {
                    // popped a real component; keep `/` if we popped to root
                } else if out.as_os_str() == "/" {
                    // `..` at the filesystem root stays at the root;
                    // keep the leading `/` so the result remains absolute.
                } else {
                    return None;
                }
            }
            Component::Normal(part) => out.push(part),
            Component::Prefix(_) => return None,
        }
    }
    // Ensure the result is absolute (`/` alone normalizes to `/`).
    if out.as_os_str().is_empty() {
        return Some(PathBuf::from("/"));
    }
    Some(out)
}

fn is_under_allowed_root(candidate: &Path, allowed_roots: &[PathBuf]) -> bool {
    let Some(normalized) = normalize_absolute(candidate) else {
        return false;
    };
    let normalized = if normalized.as_os_str().is_empty() {
        PathBuf::from("/")
    } else {
        normalized
    };
    allowed_roots.iter().any(|root| {
        let Some(normalized_root) = normalize_absolute(root) else {
            return false;
        };
        let normalized_root = if normalized_root.as_os_str().is_empty() {
            PathBuf::from("/")
        } else {
            normalized_root
        };
        normalized.starts_with(&normalized_root)
    })
}

#[utoipa::path(
    get,
    path = "/api/v1/collections",
    tag = "collections",
    description = "Collections visible to the caller. The `lgl_session` cookie is required. The server filesystem root is never exposed.",
    responses(
        (status = 200, description = "Visible collections", body = Vec<CollectionDto>),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn list_collections(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let (ctx, db) = match authenticated_db(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let is_admin = ctx.is_admin();
    let rows = match db.visible_collections(ctx.user_id, is_admin).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "collections list failed");
            return internal_error();
        }
    };
    // `owner` (plan §2.1) gates the UI Delete button; the server
    // re-checks owner/admin on every DELETE regardless. Admins see
    // every collection as owner (they may unregister any of them).
    let caller_uuid = if is_admin {
        None
    } else {
        match db.get_user(ctx.user_id).await {
            Ok(row) => Some(row.uuid),
            Err(e) => {
                tracing::warn!(error = %e, "collections owner lookup failed");
                return internal_error();
            }
        }
    };
    let items: Vec<CollectionDto> = rows
        .into_iter()
        .map(|r| CollectionDto {
            owner: is_admin
                || (caller_uuid.is_some() && r.owner_user_id.as_deref() == caller_uuid.as_deref()),
            uuid: r.uuid,
            name: r.name,
            mode: r.mode,
            level: r.level,
            book_count: r.book_count,
        })
        .collect();
    Json(items).into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/collections",
    tag = "collections",
    description = "Create a private collection owned by the caller. Local (`backend` omitted or `\"local\"`, the default): any authenticated user may create under admin-configured `allowed_roots`; admins may use a free-form absolute path. `name` must be 1-200 characters after trimming (chars, not bytes), `path` a non-empty absolute directory path, `mode` `readonly` or `managed`. Duplicate name or root path is 409. A missing or non-directory path is 422. Non-admins outside `allowed_roots` (or any non-admin when none are configured) are 403 `forbidden`. S3 (`backend: \"s3\"`): ADMIN-ONLY (non-admins are 403 `forbidden`) because `allowed_roots` is filesystem-only and s3 needs credentials the caller must not supply. Requires `s3_bucket` + `s3_prefix` (key-prefix rules: no empty, `.`/`..` segments, leading/trailing slashes, or backslashes; empty prefix rejected); `s3_region`/`s3_endpoint` are optional (inherit `[s3]` config). A non-empty `path` with `s3` is 400. Skips `allowed_roots` and the existence check, performs no S3 I/O. Duplicate `(s3_bucket, s3_prefix)` is 409 `conflict`.",
    request_body = CreateCollectionRequest,
    responses(
        (status = 201, description = "Collection created", body = CollectionDto),
        (status = 400, description = "Invalid name/backend/mode/location or request body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Non-admin outside allowed_roots (or none configured); non-admin creating an s3 collection", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Collection name, root path, or s3 bucket/prefix already exists", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Path does not exist or is not a directory (local only)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn create_collection(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<CreateCollectionRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_writer(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let req = match json_body(body, "create collection body rejected") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let name = req.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "name must be 1-200 characters",
        );
    }
    // Backend discriminator (default `local` when omitted, so every
    // pre-s3 payload is unchanged). Unknown values are 400, never a
    // silent guess.
    let is_s3 = match req.backend.as_deref().unwrap_or("local") {
        "local" => false,
        "s3" => true,
        _ => {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "backend must be local or s3",
            );
        }
    };
    let mode = match req.mode.as_str() {
        "readonly" => lgl_core::CollectionMode::Readonly,
        "managed" => lgl_core::CollectionMode::Managed,
        _ => {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "mode must be readonly or managed",
            );
        }
    };
    let mode_s = match mode {
        lgl_core::CollectionMode::Readonly => "readonly",
        lgl_core::CollectionMode::Managed => "managed",
    };
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    // Duplicate name fast-path before any FS access; insert Conflict
    // below closes the name/root_path (local) or bucket/prefix (s3)
    // race.
    match db.get_collection_by_name(&name).await {
        Ok(_) => {
            return problem(
                StatusCode::CONFLICT,
                "conflict",
                "collection name already exists",
            );
        }
        Err(lgl_storage::StorageError::NotFound(_)) => {}
        Err(e) => {
            tracing::warn!(error = %e, "create collection lookup failed");
            return internal_error();
        }
    }
    if is_s3 {
        // S3 branch (ADR-0004 D3/D4): admin-only, validated location,
        // no `allowed_roots`, no existence check, no S3 I/O.
        let s3_bad = |e: lgl_storage::StorageError| -> Response {
            match e {
                lgl_storage::StorageError::InvalidInput(msg) => {
                    problem(StatusCode::BAD_REQUEST, "invalid_input", &msg)
                }
                other => {
                    tracing::warn!(error = %other, "s3 field validation failed");
                    internal_error()
                }
            }
        };
        if let Some(path) = req.path.as_deref()
            && !path.trim().is_empty()
        {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "path must be empty for s3 collections",
            );
        }
        let bucket = match req
            .s3_bucket
            .as_deref()
            .map(lgl_storage::validate_s3_bucket)
        {
            Some(Ok(b)) => b,
            Some(Err(e)) => return s3_bad(e),
            None => {
                return problem(
                    StatusCode::BAD_REQUEST,
                    "invalid_input",
                    "s3_bucket must be a non-empty name without slashes",
                );
            }
        };
        let prefix = match req
            .s3_prefix
            .as_deref()
            .map(lgl_storage::validate_s3_prefix)
        {
            Some(Ok(p)) => p,
            Some(Err(e)) => return s3_bad(e),
            None => {
                return problem(
                    StatusCode::BAD_REQUEST,
                    "invalid_input",
                    "s3 prefix must be a key prefix without empty, `.` or `..` segments",
                );
            }
        };
        let region = match lgl_storage::validate_s3_region(req.s3_region.as_deref()) {
            Ok(r) => r,
            Err(e) => return s3_bad(e),
        };
        let endpoint = match lgl_storage::validate_s3_endpoint(req.s3_endpoint.as_deref()) {
            Ok(e) => e,
            Err(e) => return s3_bad(e),
        };
        if !ctx.is_admin() {
            return forbidden_response();
        }
        match db.s3_bucket_prefix_in_use(&bucket, &prefix).await {
            Ok(true) => {
                return problem(
                    StatusCode::CONFLICT,
                    "conflict",
                    "s3 bucket/prefix already in use",
                );
            }
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(error = %e, "create s3 collection lookup failed");
                return internal_error();
            }
        }
        let owner = match db.get_user(ctx.user_id).await {
            Ok(row) => row.uuid,
            Err(e) => {
                tracing::warn!(error = %e, "create collection owner lookup failed");
                return internal_error();
            }
        };
        let row = match db
            .create_s3_collection(
                &name,
                &bucket,
                &prefix,
                region.as_deref(),
                endpoint.as_deref(),
                mode,
                false,
                Some(&owner),
            )
            .await
        {
            Ok(row) => row,
            Err(lgl_storage::StorageError::Conflict(_)) => {
                return problem(
                    StatusCode::CONFLICT,
                    "conflict",
                    "s3 bucket/prefix already in use",
                );
            }
            Err(lgl_storage::StorageError::InvalidInput(msg)) => {
                return problem(StatusCode::BAD_REQUEST, "invalid_input", &msg);
            }
            Err(e) => {
                tracing::warn!(error = %e, "s3 collection creation failed");
                return internal_error();
            }
        };
        // Owner write grant (plan §2.1: the owner row is inserted at
        // creation). Without it the creator would not see their own
        // collection; a failure here is a server error after the row
        // insert (no combined storage transaction exists for this pair).
        if let Err(e) = db
            .grant_access(row.id, ctx.user_id, "write", Some("creator"))
            .await
        {
            tracing::warn!(error = %e, "collection owner grant failed");
            return internal_error();
        }
        let dto = CollectionDto {
            owner: true,
            uuid: row.uuid,
            name: row.name,
            mode: mode_s.to_string(),
            level: "write".to_string(),
            book_count: 0,
        };
        return (StatusCode::CREATED, Json(dto)).into_response();
    }
    // Local branch (unchanged): path bounds, allowlist, FS check.
    let trimmed_path = req.path.as_deref().unwrap_or("").trim().to_string();
    if trimmed_path.is_empty() {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "path must not be empty",
        );
    }
    let candidate = PathBuf::from(&trimmed_path);
    let Some(normalized) = normalize_absolute(&candidate) else {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "path must be absolute",
        );
    };
    // Allowlist policy for non-admins, before any FS access. Empty
    // config means non-admins cannot create at all (clear message);
    // otherwise the denial is generic so the response cannot probe
    // the allowlist contents.
    if !ctx.is_admin() {
        if state.allowed_roots.is_empty() {
            return problem(
                StatusCode::FORBIDDEN,
                "forbidden",
                "collection creation is disabled for non-admin users (no allowed roots configured)",
            );
        }
        if !is_under_allowed_root(&normalized, &state.allowed_roots) {
            return forbidden_response();
        }
    }
    // Descriptor-relative existence check: open_collection opens the
    // root with NOFOLLOW|DIRECTORY (Linux backend) and rejects a
    // symlink root, a file, or a missing path. Never
    // canonicalize-then-open user input.
    if lgl_collfs::open_collection(&normalized, false).is_err() {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_path",
            "path does not exist or is not a directory",
        );
    }
    let root_str = match normalized.to_str() {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "path must be valid UTF-8",
            );
        }
    };
    let owner = match db.get_user(ctx.user_id).await {
        Ok(row) => row.uuid,
        Err(e) => {
            tracing::warn!(error = %e, "create collection owner lookup failed");
            return internal_error();
        }
    };
    let row = match db
        .create_collection(&name, &root_str, mode, false, Some(&owner))
        .await
    {
        Ok(row) => row,
        Err(lgl_storage::StorageError::Conflict(_)) => {
            return problem(
                StatusCode::CONFLICT,
                "conflict",
                "collection name already exists",
            );
        }
        Err(e) => {
            tracing::warn!(error = %e, "collection creation failed");
            return internal_error();
        }
    };
    // Owner write grant (plan §2.1: the owner row is inserted at
    // creation). Without it the creator would not see their own
    // collection; a failure here is a server error after the row
    // insert (no combined storage transaction exists for this pair).
    if let Err(e) = db
        .grant_access(row.id, ctx.user_id, "write", Some("creator"))
        .await
    {
        tracing::warn!(error = %e, "collection owner grant failed");
        return internal_error();
    }
    let dto = CollectionDto {
        owner: true,
        uuid: row.uuid,
        name: row.name,
        mode: mode_s.to_string(),
        level: "write".to_string(),
        book_count: 0,
    };
    (StatusCode::CREATED, Json(dto)).into_response()
}

#[utoipa::path(
    delete,
    path = "/api/v1/collections/{name}",
    tag = "collections",
    description = "Unregister a collection by name (owner or admin only). Unregisters ONLY the database rows: the collection row + `collection_access` rows, orphan books (books whose files live only in this collection together with their file/shelf-membership rows), and for books with files in other collections only this collection's file rows. Files on disk are never touched — the collection directory and every file stay byte-identical, for managed collections exactly as for readonly ones. Shelf rows stay (an emptied shelf is a valid empty shelf). A scan currently in progress on the collection is 409 `conflict` rather than a half-delete. Invisible and nonexistent collections are the identical 404 `not_found`; a visible collection where the caller is neither owner nor admin is 403 `forbidden`.",
    params(("name" = String, Path, description = "Collection name")),
    responses(
        (status = 204, description = "Collection unregistered"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Caller is neither the collection owner nor an admin", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Collection is invisible or nonexistent (identical either way)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "A scan is in progress on the collection", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn delete_collection(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(name): AxumPath<String>,
) -> Response {
    let (ctx, db) = match authenticated_writer_db(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let coll = match db.get_collection_by_name(&name).await {
        Ok(c) => c,
        Err(lgl_storage::StorageError::NotFound(_)) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "delete collection lookup failed");
            return internal_error();
        }
    };
    // Invisible is the identical 404 as nonexistent (read is
    // checked before ownership, so a 403 can never probe an
    // invisible collection's existence).
    let authz = lgl_auth::DbAuthz::new(db.clone());
    let can_read = match authz.can_read_collection(&ctx, coll.id).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "delete collection read check failed");
            return internal_error();
        }
    };
    if !can_read {
        return not_found_response();
    }
    let is_owner = if ctx.is_admin() {
        true
    } else {
        match db.get_user(ctx.user_id).await {
            Ok(me) => coll.owner_user_id.as_deref() == Some(me.uuid.as_str()),
            Err(e) => {
                tracing::warn!(error = %e, "delete collection owner lookup failed");
                return internal_error();
            }
        }
    };
    if !is_owner {
        return forbidden_response();
    }
    match db.delete_collection(coll.id).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => not_found_response(),
        Err(lgl_storage::StorageError::Conflict(_)) => problem(
            StatusCode::CONFLICT,
            "conflict",
            "collection scan in progress — delete is not allowed while a scan is running",
        ),
        Err(e) => {
            tracing::warn!(error = %e, "delete collection failed");
            internal_error()
        }
    }
}
