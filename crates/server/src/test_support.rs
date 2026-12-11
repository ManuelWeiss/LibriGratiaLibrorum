//! Shared in-process HTTP client for the router tests.

use axum::Router;
use axum::body::to_bytes;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, StatusCode, header};
use std::net::SocketAddr;
use tower::ServiceExt;

use crate::app::build_router;
use crate::state::AppState;
pub(crate) async fn get(app: Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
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

pub(crate) async fn get_with_cookie(
    app: Router,
    uri: &str,
    cookie: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut b = axum::http::Request::builder().uri(uri);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    let res = app
        .oneshot(b.body(axum::body::Body::empty()).unwrap())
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

pub(crate) async fn get_with_auth(
    app: Router,
    uri: &str,
    cookie: Option<&str>,
    bearer: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut b = axum::http::Request::builder().uri(uri);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if let Some(t) = bearer {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let res = app
        .oneshot(b.body(axum::body::Body::empty()).unwrap())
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

pub(crate) async fn post_json(
    app: Router,
    uri: &str,
    cookie: Option<&str>,
    json: &str,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut b = axum::http::Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    let res = app
        .oneshot(b.body(axum::body::Body::from(json.to_string())).unwrap())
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

#[allow(clippy::too_many_arguments)]
pub(crate) async fn send(
    app: Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    bearer: Option<&str>,
    body: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut b = axum::http::Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if let Some(t) = bearer {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    if body.is_some() {
        b = b.header(header::CONTENT_TYPE, "application/json");
    }
    let body = body.map_or_else(axum::body::Body::empty, |s| {
        axum::body::Body::from(s.to_string())
    });
    let res = app.oneshot(b.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

pub(crate) async fn get_with_origin(app: Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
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

pub(crate) fn assert_security_headers(headers: &HeaderMap) {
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
    assert_eq!(
        headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("private, no-store"),
        "Cache-Control"
    );
}

pub(crate) fn temp_app() -> (tempfile::TempDir, Router) {
    let dir = tempfile::tempdir().unwrap();
    let app = build_router(AppState::new(dir.path().to_path_buf()));
    let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    (dir, app)
}

pub(crate) async fn db_app(https_enforced: bool) -> (tempfile::TempDir, lgl_storage::Db, Router) {
    let dir = tempfile::tempdir().unwrap();
    let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let state = AppState::with_db(dir.path().to_path_buf(), db.clone(), https_enforced);
    let app = build_router(state);
    let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    (dir, db, app)
}

pub(crate) async fn seed_user(
    db: &lgl_storage::Db,
    username: &str,
    password: &str,
    role: &str,
) -> lgl_storage::UserRow {
    let hash = lgl_auth::hash_password(password).unwrap();
    db.create_user(username, None, &hash, role).await.unwrap()
}

pub(crate) fn cookie_from(headers: &HeaderMap) -> String {
    let set_cookie = headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    let pair = set_cookie.split(';').next().unwrap();
    pair.to_string()
}

pub(crate) async fn login_ok(app: Router, username: &str, password: &str) -> (HeaderMap, Vec<u8>) {
    let body = serde_json::json!({"username": username, "password": password}).to_string();
    let (status, headers, resp) = post_json(app, "/api/v1/auth/login", None, &body).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "login ok: {:?}",
        String::from_utf8_lossy(&resp)
    );
    (headers, resp)
}

pub(crate) const NONEXISTENT_UUID: &str = "00000000-0000-7000-8000-000000000000";
