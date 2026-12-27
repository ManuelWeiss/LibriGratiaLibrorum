//! Admin-only user management (`/api/v1/admin/users`).
//!
//! Logged-out is the identical 401; an authenticated non-admin is 403
//! `forbidden`. Bounds mirror CLI `user_add` (username 1-64 chars,
//! password 12-64 chars, counted in chars) and are enforced *before*
//! any argon2 hashing. `display_name` is capped at 128 chars. Bootstrap
//! stays CLI-only (no first-user logic over HTTP; role via `admin`).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_users::{
    AdminSessionDto, AdminUserDto, CreateUserRequest, PatchUserRequest, ResetPasswordRequest,
};
use crate::errors::{forbidden_response, internal_error, json_body, not_found_response, problem};
use crate::session::{authenticated_db, authenticated_writer, db_ref};
use crate::state::AppState;

fn user_dto(row: &lgl_storage::UserRow) -> AdminUserDto {
    AdminUserDto {
        uuid: row.uuid.clone(),
        username: row.username.clone(),
        display_name: row.display_name.clone(),
        role: row.role.clone(),
        disabled: row.disabled,
        created: row.created_at.clone(),
    }
}

fn session_dto(row: &lgl_storage::SessionRow) -> AdminSessionDto {
    // Only non-secret columns cross the wire (`row.id` is never mapped).
    AdminSessionDto {
        prefix: row.prefix.clone(),
        user_agent: row.user_agent.clone(),
        expires_at: row.expires_at.clone(),
        absolute_expires_at: row.absolute_expires_at.clone(),
    }
}

pub(crate) fn require_admin(ctx: &lgl_auth::AuthnContext) -> Result<(), Response> {
    if ctx.is_admin() {
        Ok(())
    } else {
        Err(forbidden_response())
    }
}

/// Username bound: 1-64 chars (chars, not bytes).
fn username_len_ok(username: &str) -> bool {
    matches!(username.chars().count(), 1..=64)
}

/// Password bound: 12-64 chars (chars, not bytes). Checked before
/// hashing so an oversized password costs nothing.
fn password_len_ok(password: &str) -> bool {
    matches!(password.chars().count(), 12..=64)
}

/// Display-name bound: at most 128 chars (chars, not bytes).
fn display_name_len_ok(display_name: Option<&str>) -> bool {
    display_name.is_none_or(|name| name.chars().count() <= 128)
}

/// Session-prefix bound: non-empty, up to 128 chars. It can only
/// *narrow* which of the target's own sessions are deleted, never widen.
fn prefix_len_ok(prefix: &str) -> bool {
    matches!(prefix.chars().count(), 1..=128)
}

fn invalid_input(message: &'static str) -> Response {
    problem(StatusCode::BAD_REQUEST, "invalid_input", message)
}

#[utoipa::path(
    get,
    path = "/api/v1/admin/users",
    tag = "admin",
    description = "List all users (admin only). The response carries uuid, username, display_name, role, disabled and created only — never password hashes or other secrets.",
    responses(
        (status = 200, description = "All users", body = Vec<AdminUserDto>),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Authenticated non-admin", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn list_admin_users(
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
    let rows = match db.list_users().await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "admin list users failed");
            return internal_error();
        }
    };
    let items: Vec<AdminUserDto> = rows.iter().map(user_dto).collect();
    Json(items).into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/admin/users",
    tag = "admin",
    description = "Create a user (admin only). `username` must be 1-64 characters, `password` 12-64 characters (same bounds as the CLI; counted in chars), and `display_name` at most 128 characters (counted in chars). `admin` selects the role (default false); there is no first-user auto-admin over HTTP (bootstrap stays CLI-only). A duplicate username is 409.",
    request_body = CreateUserRequest,
    responses(
        (status = 201, description = "User created", body = AdminUserDto),
        (status = 400, description = "Invalid username/password/display_name or request body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Authenticated non-admin", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Username already exists", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn create_admin_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<CreateUserRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_writer(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_admin(&ctx) {
        return resp;
    }
    let req = match json_body(body, "create user body rejected") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if !username_len_ok(&req.username) {
        return invalid_input("username must be 1-64 characters");
    }
    if !password_len_ok(&req.password) {
        return invalid_input("password must be 12-64 characters");
    }
    if !display_name_len_ok(req.display_name.as_deref()) {
        return invalid_input("display_name must be at most 128 characters");
    }
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    // Duplicate fast-path before the costly hash; the insert's Conflict arm closes the race.
    match db.get_user_by_name(&req.username).await {
        Ok(_) => {
            return problem(StatusCode::CONFLICT, "conflict", "username already exists");
        }
        Err(lgl_storage::StorageError::NotFound(_)) => {}
        Err(e) => {
            tracing::warn!(error = %e, "create user lookup failed");
            return internal_error();
        }
    }
    let hash = match lgl_auth::hash_password(&req.password) {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!(error = %e, "password hashing failed");
            return internal_error();
        }
    };
    let role = if req.admin { "admin" } else { "user" };
    match db
        .create_user(&req.username, req.display_name.as_deref(), &hash, role)
        .await
    {
        Ok(row) => (StatusCode::CREATED, Json(user_dto(&row))).into_response(),
        Err(lgl_storage::StorageError::Conflict(_)) => {
            problem(StatusCode::CONFLICT, "conflict", "username already exists")
        }
        Err(e) => {
            tracing::warn!(error = %e, "user creation failed");
            internal_error()
        }
    }
}

#[utoipa::path(
    patch,
    path = "/api/v1/admin/users/{username}",
    tag = "admin",
    description = "Disable or enable a user (admin only; disabling also revokes the target's sessions). An admin cannot disable themselves (422) so the last admin can never be locked out. An unknown username is the identical 404.",
    params(("username" = String, Path, description = "Target username")),
    request_body = PatchUserRequest,
    responses(
        (status = 200, description = "Updated user", body = AdminUserDto),
        (status = 400, description = "Invalid request body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Authenticated non-admin", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown username", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "An admin cannot disable themselves", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn patch_admin_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(username): Path<String>,
    body: Result<Json<PatchUserRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_writer(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_admin(&ctx) {
        return resp;
    }
    let req = match json_body(body, "patch user body rejected") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    let target = match db.get_user_by_name(&username).await {
        Ok(row) => row,
        Err(lgl_storage::StorageError::NotFound(_)) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "patch user lookup failed");
            return internal_error();
        }
    };
    // Compare by id, not by username spelling (self-enable is a no-op).
    if req.disabled && target.id == ctx.user_id {
        return problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "cannot_disable_self",
            "you cannot disable your own account",
        );
    }
    if let Err(e) = db.disable_user(target.id, req.disabled).await {
        tracing::warn!(error = %e, "disable user failed");
        return internal_error();
    }
    match db.get_user(target.id).await {
        Ok(row) => Json(user_dto(&row)).into_response(),
        Err(lgl_storage::StorageError::NotFound(_)) => not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "patched user re-read failed");
            internal_error()
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/admin/users/{username}/password",
    tag = "admin",
    description = "Reset a user's password (admin only; self-reset allowed). The password must be 12-64 characters (same bound as creation). Resetting revokes the target's sessions (a self-reset therefore ends the current session too). An unknown username is the identical 404.",
    params(("username" = String, Path, description = "Target username")),
    request_body = ResetPasswordRequest,
    responses(
        (status = 204, description = "Password updated"),
        (status = 400, description = "Invalid password or request body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Authenticated non-admin", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown username", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn reset_admin_user_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(username): Path<String>,
    body: Result<Json<ResetPasswordRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_writer(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_admin(&ctx) {
        return resp;
    }
    let req = match json_body(body, "reset password body rejected") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if !password_len_ok(&req.password) {
        return invalid_input("password must be 12-64 characters");
    }
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    let target = match db.get_user_by_name(&username).await {
        Ok(row) => row,
        Err(lgl_storage::StorageError::NotFound(_)) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "password reset lookup failed");
            return internal_error();
        }
    };
    let hash = match lgl_auth::hash_password(&req.password) {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!(error = %e, "password hashing failed");
            return internal_error();
        }
    };
    match db.set_password_hash(target.id, &hash).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => {
            tracing::warn!(error = %e, "password reset failed");
            internal_error()
        }
    }
}

/// Target-user lookup for the session routes (unknown = identical 404).
async fn target_user(
    db: &lgl_storage::Db,
    username: &str,
    log: &'static str,
) -> Result<lgl_storage::UserRow, Response> {
    match db.get_user_by_name(username).await {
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
    path = "/api/v1/admin/users/{username}/sessions",
    tag = "admin",
    description = "List a user's sessions (admin only). Each entry carries only the non-secret `prefix` (12 hex chars, identification only), `user_agent`, `expires_at` and `absolute_expires_at` — never the session id hash or secret, which are the credential itself. An unknown username is the identical 404.",
    params(("username" = String, Path, description = "Target username")),
    responses(
        (status = 200, description = "The user's sessions", body = Vec<AdminSessionDto>),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Authenticated non-admin", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown username", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn list_admin_user_sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Response {
    let (ctx, db) = match authenticated_db(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_admin(&ctx) {
        return resp;
    }
    let target = match target_user(&db, &username, "list sessions lookup failed").await {
        Ok(row) => row,
        Err(resp) => return resp,
    };
    let rows = match db.list_user_sessions(target.id).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "list sessions failed");
            return internal_error();
        }
    };
    let items: Vec<AdminSessionDto> = rows.iter().map(session_dto).collect();
    Json(items).into_response()
}

#[utoipa::path(
    delete,
    path = "/api/v1/admin/users/{username}/sessions/{prefix}",
    tag = "admin",
    description = "Revoke a user's sessions by `prefix` (admin only): deletes every session of that user whose stored 12-char prefix equals the path value (normally one). Idempotent — 204 even when nothing matched, so a repeated revoke is indistinguishable from a first one. The prefix is an identification key only, never a credential. An unknown username is the identical 404.",
    params(
        ("username" = String, Path, description = "Target username"),
        ("prefix" = String, Path, description = "Session prefix to revoke (1-128 chars)")
    ),
    responses(
        (status = 204, description = "Sessions with that prefix revoked (idempotent)"),
        (status = 400, description = "Invalid prefix", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Authenticated non-admin", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown username", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn revoke_admin_user_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((username, prefix)): Path<(String, String)>,
) -> Response {
    let ctx = match authenticated_writer(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_admin(&ctx) {
        return resp;
    }
    if !prefix_len_ok(&prefix) {
        return invalid_input("prefix must be 1-128 characters");
    }
    let db = match db_ref(&state) {
        Ok(db) => db,
        Err(resp) => return resp,
    };
    let target = match target_user(db, &username, "revoke session lookup failed").await {
        Ok(row) => row,
        Err(resp) => return resp,
    };
    // Only the target's own sessions whose prefix matches are deleted
    // (hash used server-side only). No match is still 204.
    let rows = match db.list_user_sessions(target.id).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "revoke session list failed");
            return internal_error();
        }
    };
    for row in rows
        .iter()
        .filter(|row| row.prefix.as_deref() == Some(prefix.as_str()))
    {
        if let Err(e) = db.delete_session(&row.id).await {
            tracing::warn!(error = %e, "revoke session delete failed");
            return internal_error();
        }
    }
    StatusCode::NO_CONTENT.into_response()
}
