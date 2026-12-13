//! Visible-collections list + private-collection creation +
//! unregister (delete).
//!
//! Create (`POST /api/v1/collections`, plan §2.1/§14.5): any
//! authenticated user may create a private collection under
//! admin-configured `allowed_roots`; admins may use a free-form
//! absolute path. Owner = creator (write).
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
//! auth (401) -> JSON shape (400 unknown fields) -> name/path/mode
//! bounds (400) -> duplicate name fast-path (409) -> allowlist policy
//! for non-admins (403) -> descriptor-relative FS existence check
//! (422). The stored `root_path` is the lexically normalized
//! absolute path (trimmed); user input is never canonicalized-then-
//! opened for validation.
//!
//! FS method (collfs rules): existence/is-dir is checked by opening
//! the root descriptor-relative via `lgl_collfs::open_collection`
//! (Linux `openat(NOFOLLOW|DIRECTORY)` against the root fd, so a
//! symlink root is rejected). Configured `allowed_roots` entries
//! are trusted config; candidate containment is a lexical
//! component-prefix check on lexically normalized paths (no
//! canonicalization of user input), so `..` escapes normalize
//! outside the root and fail closed to 403 before any FS access.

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
    description = "Create a private collection owned by the caller. Any authenticated user may create under admin-configured `allowed_roots`; admins may use a free-form absolute path. `name` must be 1-200 characters after trimming (chars, not bytes), `path` a non-empty absolute directory path, `mode` `readonly` or `managed`. Duplicate name or root path is 409. A missing or non-directory path is 422. Non-admins outside `allowed_roots` (or any non-admin when none are configured) are 403 `forbidden`.",
    request_body = CreateCollectionRequest,
    responses(
        (status = 201, description = "Collection created", body = CollectionDto),
        (status = 400, description = "Invalid name/path/mode or request body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Non-admin outside allowed_roots (or none configured)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Collection name or root path already exists", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Path does not exist or is not a directory", body = ProblemDetails, content_type = "application/problem+json")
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
    let trimmed_path = req.path.trim().to_string();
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
    // Duplicate fast-path before any FS access; insert Conflict below
    // closes the name/root_path race.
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
