//!
//! Liveness (`/healthz`) and readiness (`/readyz`) probes.
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use lgl_api::{Health, ProblemDetails};

use crate::errors::problem;
use crate::state::AppState;

#[utoipa::path(
    get,
    path = "/healthz",
    tag = "health",
    responses((status = 200, description = "Liveness ok", body = Health))
)]
pub(crate) async fn healthz() -> Json<Health> {
    Json(Health::default())
}

#[utoipa::path(
    get,
    path = "/readyz",
    tag = "health",
    responses(
        (status = 200, description = "Database ready", body = Health),
        (status = 503, description = "Database not ready", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn readyz(State(state): State<AppState>) -> Response {
    let db_path = state.data_dir.join("db.sqlite");
    match lgl_storage::Db::open_read_only(&db_path).await {
        Ok(db) => match db.integrity_check().await {
            Ok(check) if check == "ok" => Json(Health::default()).into_response(),
            Ok(other) => {
                tracing::warn!(result = %other, "readiness integrity check not ok");
                problem(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "database_unavailable",
                    "database is not ready",
                )
            }
            Err(e) => {
                tracing::warn!(error = %e, "readiness integrity check failed");
                problem(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "database_unavailable",
                    "database is not ready",
                )
            }
        },
        Err(e) => {
            tracing::warn!(error = %e, "readiness open failed");
            problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "database_unavailable",
                "database is not ready",
            )
        }
    }
}
