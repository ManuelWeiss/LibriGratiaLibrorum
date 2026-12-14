//! Embedded-SPA tests.

use axum::http::{HeaderMap, StatusCode};

use crate::frontend::mime_for;
use crate::test_support::{cookie_from, get, send, temp_app};

async fn request(
    app: axum::Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    body: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    send(app, method, uri, cookie, None, body).await
}

async fn db_app() -> (tempfile::TempDir, lgl_storage::Db, axum::Router) {
    crate::test_support::db_app(true).await
}

async fn seed_user(db: &lgl_storage::Db, username: &str, password: &str) {
    crate::test_support::seed_user(db, username, password, "user").await;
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
async fn reader_frame_is_frameable_only_by_self_when_built() {
    let (_dir, app) = temp_app();
    let (status, headers, body) = get(app, "/reader-frame.html").await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8_lossy(&body);
    // Clean-checkout placeholder builds (no Vite) have no frame
    // asset: the SPA fallback serves index.html there. Only the
    // real build carries the frame page, and only it may be framed.
    if text.contains("reader-placeholder") {
        let csp = headers
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert_eq!(csp, "default-src 'self'; frame-ancestors 'self'");
    } else {
        assert_app_headers(&headers);
    }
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
