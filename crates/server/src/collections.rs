//! Visible-collections list (`GET /api/v1/collections`).

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;

use crate::dto_auth::CollectionDto;
use crate::errors::{db_unavailable, internal_error};
use crate::session::authenticated_user;
use crate::state::AppState;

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
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let is_admin = ctx.is_admin();
    let rows = match db.visible_collections(ctx.user_id, is_admin).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "collections list failed");
            return internal_error();
        }
    };
    let items: Vec<CollectionDto> = rows
        .into_iter()
        .map(|r| CollectionDto {
            uuid: r.uuid,
            name: r.name,
            mode: r.mode,
            level: r.level,
            book_count: r.book_count,
        })
        .collect();
    Json(items).into_response()
}
