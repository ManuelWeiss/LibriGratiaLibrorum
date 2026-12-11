//! Per-user shelves: list / create / get / delete.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::books::book_dto;
use crate::dto_shelves::{CreateShelfRequest, ShelfDetailDto, ShelfDto};
use crate::errors::{
    db_unavailable, internal_error, not_found_response, problem, require_write_scope,
};
use crate::session::authenticated_user;
use crate::state::AppState;

#[utoipa::path(
    get,
    path = "/api/v1/shelves",
    tag = "shelves",
    description = "The caller's own shelves (own rows only; admins included — shelf ownership is never widened). `book_count` counts visible books only, so it cannot leak book existence after access is revoked. No shelf-sharing mechanism exists yet: the `shared` flag is stored but grants nothing (see storage docs).",
    responses(
        (status = 200, description = "Own shelves", body = Vec<ShelfDto>),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn list_shelves(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let rows = match db.list_shelves(ctx.user_id, ctx.is_admin()).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "shelves list failed");
            return internal_error();
        }
    };
    let items: Vec<ShelfDto> = rows
        .into_iter()
        .map(|s| ShelfDto {
            uuid: s.uuid,
            name: s.name,
            shared: s.shared,
            book_count: s.book_count,
        })
        .collect();
    Json(items).into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/shelves",
    tag = "shelves",
    description = "Create a shelf owned by the caller. `name` must be 1-200 characters after trimming (no control characters). The `shared` flag is stored but grants nothing: there is no shelf-share mechanism yet and access stays own-only.",
    request_body = CreateShelfRequest,
    responses(
        (status = 201, description = "Shelf created", body = ShelfDto),
        (status = 400, description = "Invalid shelf name or body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn create_shelf(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<CreateShelfRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_write_scope(&ctx) {
        return resp;
    }
    let Json(req) = match body {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "create shelf body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "shelf name must be 1-200 characters",
        );
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let shelf = match db.create_shelf(ctx.user_id, name, req.shared).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "shelf creation failed");
            return internal_error();
        }
    };
    let dto = ShelfDto {
        uuid: shelf.uuid,
        name: shelf.name,
        shared: shelf.shared,
        book_count: 0,
    };
    (StatusCode::CREATED, Json(dto)).into_response()
}

#[utoipa::path(
    get,
    path = "/api/v1/shelves/{uuid}",
    tag = "shelves",
    description = "One owned shelf with its visible books in shelf order. Another user's shelf uuid and a nonexistent uuid are an identical 404 (never 403); book membership is re-checked on every read, so books the caller can no longer read drop out of the list and the count.",
    params(("uuid" = String, Path, description = "Shelf uuid")),
    responses(
        (status = 200, description = "Owned shelf with visible books", body = ShelfDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Shelf not found or not owned (identical either way)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn get_shelf(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let shelf = match db.get_shelf(ctx.user_id, ctx.is_admin(), &uuid).await {
        Ok(Some(s)) => s,
        Ok(None) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "shelf read failed");
            return internal_error();
        }
    };
    let books = match db
        .visible_shelf_books(ctx.user_id, ctx.is_admin(), &uuid)
        .await
    {
        Ok(Some(b)) => b,
        Ok(None) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "shelf books read failed");
            return internal_error();
        }
    };
    let book_count = books.len() as i64;
    Json(ShelfDetailDto {
        uuid: shelf.uuid,
        name: shelf.name,
        shared: shelf.shared,
        book_count,
        books: books.into_iter().map(book_dto).collect(),
    })
    .into_response()
}

#[utoipa::path(
    delete,
    path = "/api/v1/shelves/{uuid}",
    tag = "shelves",
    description = "Delete an owned shelf (its book memberships go with it). Another user's shelf uuid and a nonexistent uuid are an identical 404.",
    params(("uuid" = String, Path, description = "Shelf uuid")),
    responses(
        (status = 204, description = "Shelf deleted"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Shelf not found or not owned (identical either way)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn delete_shelf(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_write_scope(&ctx) {
        return resp;
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    match db.delete_shelf(ctx.user_id, &uuid).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "shelf delete failed");
            internal_error()
        }
    }
}
