//! Embedded-SPA tests.

use axum::body::{Body, to_bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, StatusCode, header};
use std::net::SocketAddr;
use tower::ServiceExt;

use crate::app::build_router;
use crate::frontend::mime_for;
use crate::state::AppState;

async fn request(
    app: axum::Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    body: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = axum::http::Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    let body = body.map_or_else(Body::empty, |s| Body::from(s.to_string()));
    let res = app.oneshot(builder.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

async fn get(app: axum::Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    request(app, "GET", uri, None, None).await
}

fn temp_app() -> (tempfile::TempDir, axum::Router) {
    let dir = tempfile::tempdir().unwrap();
    let app = build_router(AppState::new(dir.path().to_path_buf()));
    let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    (dir, app)
}

async fn db_app() -> (tempfile::TempDir, lgl_storage::Db, axum::Router) {
    let dir = tempfile::tempdir().unwrap();
    let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let state = AppState::with_db(dir.path().to_path_buf(), db.clone(), true);
    let app = build_router(state);
    let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    (dir, db, app)
}

async fn seed_user(db: &lgl_storage::Db, username: &str, password: &str) {
    let hash = lgl_auth::hash_password(password).unwrap();
    db.create_user(username, None, &hash, "user").await.unwrap();
}

fn cookie_from(headers: &HeaderMap) -> String {
    let set_cookie = headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    set_cookie.split(';').next().unwrap().to_string()
}

fn assert_app_headers(headers: &HeaderMap) {
    assert_eq!(
        headers
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff"),
        "X-Content-Type-Options: nosniff"
    );
    let csp = headers
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(csp.contains("frame-ancestors 'none'"), "CSP img: {csp:?}");
}

#[test]
fn mime_mapping_covers_vite_assets() {
    assert_eq!(mime_for("index.html"), "text/html; charset=utf-8");
    assert_eq!(
        mime_for("assets/index-abc123.js"),
        "text/javascript; charset=utf-8"
    );
    assert_eq!(
        mime_for("assets/index-abc123.css"),
        "text/css; charset=utf-8"
    );
    assert_eq!(mime_for("robots.txt"), "text/plain; charset=utf-8");
    assert_eq!(mime_for("x.PNG"), "image/png");
    assert_eq!(mime_for("no-extension"), "application/octet-stream");
}

#[tokio::test]
async fn root_serves_the_app() {
    let (_dir, app) = temp_app();
    let (status, headers, body) = get(app, "/").await;
    assert_eq!(status, StatusCode::OK);
    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.starts_with("text/html"),
        "html ct: {content_type:?}"
    );
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("id=\"app\""), "placeholder/built marker");
    assert!(text.contains("Libri gratia librorum"), "app title");
    assert_app_headers(&headers);
}

#[tokio::test]
async fn spa_fallback_serves_index_for_client_routes() {
    let (_dir, app) = temp_app();
    let (_, _, root_body) = get(app.clone(), "/").await;
    for uri in ["/books", "/shelves/some-uuid", "/missing", "/nope"] {
        let (status, headers, body) = get(app.clone(), uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(body, root_body, "{uri}: SPA fallback serves index.html");
        assert_app_headers(&headers);
    }
}

#[tokio::test]
async fn static_asset_has_correct_mime_and_nosniff() {
    let (_dir, app) = temp_app();
    let (status, headers, _) = get(app, "/robots.txt").await;
    assert_eq!(status, StatusCode::OK);
    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.starts_with("text/plain"),
        "robots.txt mime: {content_type:?}"
    );
    assert_app_headers(&headers);
}

#[tokio::test]
async fn head_root_returns_headers_without_body() {
    let (_dir, app) = temp_app();
    let (status, headers, body) = request(app, "HEAD", "/", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.is_empty(), "HEAD body must be empty");
    assert!(headers.get("content-length").is_some());
}

#[tokio::test]
async fn api_unknown_paths_stay_problem_json_404() {
    let (_dir, app) = temp_app();
    for uri in ["/api/nope", "/api/v1/nope", "/api"] {
        let (status, headers, body) = get(app.clone(), uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(
            headers.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json"),
            "{uri} stays problem+json",
        );
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["status"], 404);
        assert_eq!(v["title"], "not_found");
        assert_app_headers(&headers);
    }
}

#[tokio::test]
async fn unknown_non_get_is_problem_not_index() {
    let (_dir, app) = temp_app();
    let (status, headers, _) = request(app, "POST", "/nope", None, Some("{}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        headers.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
}

#[tokio::test]
async fn login_round_trip_through_served_router() {
    let (_dir, db, app) = db_app().await;
    seed_user(&db, "alice", "correct-horse-123").await;
    let (status, _, _) = get(app.clone(), "/").await;
    assert_eq!(status, StatusCode::OK, "app served alongside API");
    let body =
        serde_json::json!({"username": "alice", "password": "correct-horse-123"}).to_string();
    let (status, headers, resp) =
        request(app.clone(), "POST", "/api/v1/auth/login", None, Some(&body)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "login: {:?}",
        String::from_utf8_lossy(&resp)
    );
    let cookie = cookie_from(&headers);
    let (status, _, resp) = request(app, "GET", "/api/v1/auth/me", Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["username"], "alice");
}
