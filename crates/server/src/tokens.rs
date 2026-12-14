//! Self-service OPDS tokens: list / issue / revoke / rotate.
//!
//! These are the OPDS-reader credentials (Bearer against `/opds`,
//! the feeds, and the download/cover links). Every route here is
//! **session-cookie only**: a bearer token — even a valid read token
//! — or a Basic credential gets the identical 401 as no credential,
//! so a leaked OPDS token can never mint further tokens (and Basic,
//! which `authenticated_user` already rejects as malformed, never
//! reaches this gate). Admin management of other users' tokens stays
//! with the CLI (`lgl token`), unchanged. Issued tokens are always
//! read-only (`["read"]`); write-scoped tokens are CLI-managed.
//!
//! A token secret is shown once, in the 201 body only: the server
//! stores prefix + SHA-256 hash, the list form carries no secret
//! material, and secrets are never logged. Revoke/rotate of another
//! user's id and of a nonexistent id are the identical 404
//! `not_found` (never 403).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_tokens::{CreateTokenRequest, TokenCreatedDto, TokenDto};
use crate::errors::{internal_error, json_body, not_found_response, problem, unauthenticated};
use crate::session::authenticated_user;
use crate::state::AppState;

/// The session-cookie credential, or the identical 401. `credential`
/// is `session:<prefix>` for cookies, `token:<prefix>` for bearer
/// tokens and `basic` for Basic auth (which never reaches here, but
/// is rejected by the same prefix check, fail closed).
async fn session_only(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<lgl_auth::AuthnContext, Response> {
    let ctx = authenticated_user(state, headers).await?;
    if ctx.credential.starts_with("session:") {
        Ok(ctx)
    } else {
        Err(unauthenticated())
    }
}

fn token_dto(row: &lgl_storage::TokenRow) -> Result<TokenDto, Response> {
    let scopes: Vec<String> = serde_json::from_str(&row.scopes).map_err(|e| {
        tracing::warn!(error = %e, token_id = row.id, "token scopes corrupt");
        internal_error()
    })?;
    Ok(TokenDto {
        id: row.id,
        name: row.name.clone(),
        prefix: row.prefix.clone(),
        scopes,
        expires_at: row.expires_at.clone(),
        last_used_at: row.last_used_at.clone(),
    })
}

fn created_dto(
    row: &lgl_storage::TokenRow,
    presented: String,
) -> Result<TokenCreatedDto, Response> {
    let base = token_dto(row)?;
    Ok(TokenCreatedDto {
        id: base.id,
        name: base.name,
        prefix: base.prefix,
        scopes: base.scopes,
        expires_at: base.expires_at,
        last_used_at: base.last_used_at,
        token: presented,
    })
}

/// Token ids are the CLI's `lgl token` ids. A non-numeric id is a
/// nonexistent id: the identical 404 (the download precedent — never
/// a 400 that would confirm the id shape is meaningful to probe).
fn token_id(raw: &str) -> Result<i64, Response> {
    raw.parse::<i64>().map_err(|_| not_found_response())
}

#[utoipa::path(
    get,
    path = "/api/v1/auth/tokens",
    tag = "auth",
    description = "The caller's own OPDS tokens (no secrets: prefixes + scopes only). Session cookie only — a bearer or Basic credential gets the identical 401, so an OPDS token cannot enumerate tokens.",
    responses(
        (status = 200, description = "Own tokens", body = Vec<TokenDto>),
        (status = 401, description = "Authentication required (session cookie only)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn list_tokens(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ctx = match session_only(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return crate::errors::db_unavailable(),
    };
    let rows = match db.list_user_tokens(ctx.user_id).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "token list failed");
            return internal_error();
        }
    };
    let mut items = Vec::with_capacity(rows.len());
    for row in &rows {
        match token_dto(row) {
            Ok(dto) => items.push(dto),
            Err(resp) => return resp,
        }
    }
    Json(items).into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/auth/tokens",
    tag = "auth",
    description = "Issue a new read-only OPDS token for the caller. `name` must be 1-64 characters after trimming (no control characters); `expires_days` (absent = never) must be 1-365 when present. There is intentionally no `scopes` field: HTTP tokens are always `read`, and asking for `write` is a 400 (write tokens are CLI-managed). The 201 body carries the presented `lgl_...` secret once — it is never stored or shown again.",
    request_body = CreateTokenRequest,
    responses(
        (status = 201, description = "Token issued (secret shown once)", body = TokenCreatedDto),
        (status = 400, description = "Invalid token name/expiry or body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (session cookie only)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn issue_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<CreateTokenRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match session_only(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let req = match json_body(body, "create token body rejected") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "token name must be 1-64 characters",
        );
    }
    if let Some(days) = req.expires_days
        && !(1..=365).contains(&days)
    {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "expires_days must be 1-365",
        );
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return crate::errors::db_unavailable(),
    };
    let (presented, prefix, token_hash) = lgl_auth::mint_token();
    let expires_at = req.expires_days.map(lgl_auth::expiry_after_days);
    let row = match db
        .create_token(
            ctx.user_id,
            name,
            &prefix,
            &token_hash,
            r#"["read"]"#,
            expires_at.as_deref(),
        )
        .await
    {
        Ok(row) => row,
        Err(e) => {
            tracing::warn!(error = %e, "token creation failed");
            return internal_error();
        }
    };
    match created_dto(&row, presented) {
        Ok(dto) => (StatusCode::CREATED, Json(dto)).into_response(),
        Err(resp) => resp,
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/auth/tokens/{id}",
    tag = "auth",
    description = "Revoke one of the caller's OPDS tokens (immediate: the very next Bearer use is the identical 401). Another user's id and a nonexistent/non-numeric id are the identical 404 (never 403). Session cookie only.",
    params(("id" = String, Path, description = "Token id")),
    responses(
        (status = 204, description = "Token revoked"),
        (status = 401, description = "Authentication required (session cookie only)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Token not found (or not owned by the caller)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn revoke_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw_id): Path<String>,
) -> Response {
    let ctx = match session_only(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let id = match token_id(&raw_id) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return crate::errors::db_unavailable(),
    };
    match db.revoke_user_token(ctx.user_id, id).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "token revoke failed");
            internal_error()
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/auth/tokens/{id}/regenerate",
    tag = "auth",
    description = "Rotate one of the caller's OPDS tokens: the old token is revoked and a new read-only token with the same name and the old expiry is issued in one transaction (no window with both or neither valid). The 201 body carries the new secret once; the old token fails with the identical 401 on its next use. Rotation always yields `read` scope (a CLI write token rotates down to read — never widened). Another user's id and a nonexistent/non-numeric id are the identical 404. Session cookie only.",
    params(("id" = String, Path, description = "Token id")),
    responses(
        (status = 201, description = "Token rotated (new secret shown once)", body = TokenCreatedDto),
        (status = 401, description = "Authentication required (session cookie only)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Token not found (or not owned by the caller)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn regenerate_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw_id): Path<String>,
) -> Response {
    let ctx = match session_only(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let id = match token_id(&raw_id) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return crate::errors::db_unavailable(),
    };
    let (presented, prefix, token_hash) = lgl_auth::mint_token();
    // The presented secret is only meaningful if the rotation
    // lands; on the 404 path nothing was minted server-side (the
    // minted material is dropped, never logged or stored).
    match db
        .rotate_user_token(ctx.user_id, id, &prefix, &token_hash)
        .await
    {
        Ok(Some(row)) => match created_dto(&row, presented) {
            Ok(dto) => (StatusCode::CREATED, Json(dto)).into_response(),
            Err(resp) => resp,
        },
        Ok(None) => not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "token regenerate failed");
            internal_error()
        }
    }
}
