//! HTTP skeleton (Phase 3, first slice).
//!
//! - `GET /healthz`: liveness, no DB touch.
//! - `GET /readyz`: opens `data_dir/db.sqlite` read-only via
//!   [`libris_storage::Db::open_read_only`] + `integrity_check`.
//! - `GET /openapi.json`: utoipa OpenAPI scaffold.
//!
//! Security headers (plan §8.2) are applied to every response via
//! `SetResponseHeaderLayer`. CORS is deny-by-default: no `CorsLayer`
//! is installed, so cross-origin reads are not allowed (same-origin only).
//! All errors are `application/problem+json` (RFC 9457).

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use libris_api::{ApiError, Health, ProblemDetails};
use std::path::PathBuf;
use tower_http::set_header::SetResponseHeaderLayer;
use utoipa::OpenApi;

#[derive(Debug, Clone)]
pub struct AppState {
    pub data_dir: PathBuf,
}

impl AppState {
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

#[derive(Debug, Clone, OpenApi)]
#[openapi(
    info(title = "LibrisGratiaLibris API", version = env!("CARGO_PKG_VERSION"), description = "Library API (Phase 3 first slice: health + OpenAPI scaffold)"),
    paths(healthz, readyz),
    components(schemas(Health, ProblemDetails))
)]
pub struct ApiDoc;

fn problem_response(status: StatusCode, problem: ProblemDetails) -> Response {
    let body = serde_json::to_vec(&problem).unwrap_or_else(|_| b"{}".to_vec());
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    (status, headers, body).into_response()
}

fn problem(status: StatusCode, code: &str, message: &str) -> Response {
    let err = ApiError::new(code, message);
    problem_response(status, err.to_problem_details(status.as_u16()))
}

#[utoipa::path(
    get,
    path = "/healthz",
    tag = "health",
    responses((status = 200, description = "Liveness ok", body = Health))
)]
async fn healthz() -> Json<Health> {
    Json(Health::default())
}

#[utoipa::path(
    get,
    path = "/readyz",
    tag = "health",
    responses(
        (status = 200, description = "Database ready", body = Health),
        (status = 503, description = "Database not ready", body = ProblemDetails)
    )
)]
async fn readyz(State(state): State<AppState>) -> Response {
    let db_path = state.data_dir.join("db.sqlite");
    match libris_storage::Db::open_read_only(&db_path).await {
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

async fn openapi_json() -> Response {
    let json = ApiDoc::openapi()
        .to_json()
        .unwrap_or_else(|_| "{}".to_string());
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    (StatusCode::OK, headers, json).into_response()
}

async fn not_found() -> Response {
    problem(StatusCode::NOT_FOUND, "not_found", "resource not found")
}

async fn method_not_allowed() -> Response {
    problem(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "method not allowed",
    )
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz).fallback(method_not_allowed))
        .route("/readyz", get(readyz).fallback(method_not_allowed))
        .route(
            "/openapi.json",
            get(openapi_json).fallback(method_not_allowed),
        )
        .fallback(not_found)
        .with_state(state)
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("referrer-policy"),
            HeaderValue::from_static("no-referrer"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'self'; frame-ancestors 'none'"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("x-frame-options"),
            HeaderValue::from_static("DENY"),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use tower::ServiceExt;

    async fn get(app: Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        let res = app
            .oneshot(
                axum::http::Request::builder()
                    .uri(uri)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let body = to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        (status, headers, body)
    }

    async fn get_with_origin(app: Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        let res = app
            .oneshot(
                axum::http::Request::builder()
                    .uri(uri)
                    .header("Origin", "https://evil.example.com")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let body = to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        (status, headers, body)
    }

    fn assert_security_headers(headers: &HeaderMap) {
        assert_eq!(
            headers
                .get("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff"),
            "X-Content-Type-Options"
        );
        assert_eq!(
            headers.get("referrer-policy").and_then(|v| v.to_str().ok()),
            Some("no-referrer"),
            "Referrer-Policy"
        );
        let csp = headers
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            csp.contains("frame-ancestors 'none'"),
            "CSP must contain frame-ancestors 'none', got {csp:?}"
        );
        assert_eq!(
            headers.get("x-frame-options").and_then(|v| v.to_str().ok()),
            Some("DENY"),
            "X-Frame-Options"
        );
    }

    fn temp_app() -> (tempfile::TempDir, Router) {
        let dir = tempfile::tempdir().unwrap();
        let app = build_router(AppState::new(dir.path().to_path_buf()));
        (dir, app)
    }

    #[tokio::test]
    async fn healthz_200_and_shape() {
        let (_dir, app) = temp_app();
        let (status, headers, body) = get(app, "/healthz").await;
        assert_eq!(status, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["status"], "ok");
        assert!(v["version"].as_str().is_some_and(|s| !s.is_empty()));
        assert_security_headers(&headers);
    }

    #[tokio::test]
    async fn readyz_200_on_good_data_dir() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("db.sqlite");
        let db = libris_storage::Db::open(&db_path).await.unwrap();
        db.checkpoint().await.unwrap();
        drop(db);

        let app = build_router(AppState::new(dir.path().to_path_buf()));
        let (status, headers, body) = get(app, "/readyz").await;
        assert_eq!(status, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["status"], "ok");
        assert_security_headers(&headers);
    }

    #[tokio::test]
    async fn readyz_503_on_invalid_data_dir() {
        // data_dir is a regular file, not a directory.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-dir");
        std::fs::write(&file, b"garbage").unwrap();
        let app = build_router(AppState::new(file.clone()));
        let (status, headers, body) = get(app, "/readyz").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            headers.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["type"], "about:blank");
        assert_eq!(v["status"], 503);
        assert!(v["title"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(v["detail"].as_str().is_some_and(|s| !s.is_empty()));
        assert_security_headers(&headers);
    }

    #[tokio::test]
    async fn readyz_503_on_missing_db() {
        // Empty dir: no db.sqlite -> read-only open must fail closed.
        let (_dir, app) = temp_app();
        let (status, _headers, body) = get(app, "/readyz").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["status"], 503);
    }

    #[tokio::test]
    async fn security_headers_on_all_surfaces() {
        let (_dir, app) = temp_app();
        let (_, headers, _) = get(app.clone(), "/healthz").await;
        assert_security_headers(&headers);
        let (_, headers, _) = get(app.clone(), "/openapi.json").await;
        assert_security_headers(&headers);
        let (_, headers, _) = get(app.clone(), "/readyz").await;
        assert_security_headers(&headers);
        let (_, headers, _) = get(app, "/missing").await;
        assert_security_headers(&headers);
    }

    #[tokio::test]
    async fn openapi_json_has_two_paths() {
        let (_dir, app) = temp_app();
        let (status, headers, body) = get(app, "/openapi.json").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(v.get("openapi").is_some(), "openapi field present");
        assert!(
            v["paths"]
                .get("/healthz")
                .is_some_and(|p| p.get("get").is_some()),
            "GET /healthz in spec"
        );
        assert!(
            v["paths"]
                .get("/readyz")
                .is_some_and(|p| p.get("get").is_some()),
            "GET /readyz in spec"
        );
    }

    #[tokio::test]
    async fn not_found_is_problem_json() {
        let (_dir, app) = temp_app();
        let (status, headers, body) = get(app, "/nope").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            headers.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["status"], 404);
        assert_security_headers(&headers);
    }

    #[tokio::test]
    async fn cors_deny_by_default() {
        let (_dir, app) = temp_app();
        let (_, headers, _) = get_with_origin(app.clone(), "/healthz").await;
        assert!(
            headers.get("access-control-allow-origin").is_none(),
            "no CORS allow-origin header (same-origin only)"
        );
        let (_, headers, _) = get_with_origin(app, "/openapi.json").await;
        assert!(headers.get("access-control-allow-origin").is_none());
    }
}
