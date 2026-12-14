//! Shared in-process HTTP client for the router tests.

use axum::Router;
use axum::body::to_bytes;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, StatusCode, header};
use std::net::SocketAddr;
use tower::ServiceExt;

use crate::app::build_router;
use crate::state::AppState;

/// One in-process request: builds the wire request from the parts the
/// public wrappers share (method, uri, optional Origin header, cookie,
/// explicit authorization value, JSON body) and returns status +
/// headers + body bytes. Extra headers live in
/// [`on_req_with_headers`]; this wrapper passes none.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn on_req(
    app: Router,
    method: &str,
    uri: &str,
    origin: bool,
    cookie: Option<&str>,
    authorization: Option<&str>,
    body: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    on_req_with_headers(app, method, uri, origin, cookie, authorization, body, &[]).await
}

/// [`on_req`] plus caller-supplied extra headers (e.g. `Range`, `Host`).
/// Extra headers are set after the shared ones, so they win on a
/// duplicate name (mirrors a real client that sets the same header).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn on_req_with_headers(
    app: Router,
    method: &str,
    uri: &str,
    origin: bool,
    cookie: Option<&str>,
    authorization: Option<&str>,
    body: Option<&str>,
    extra_headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut b = axum::http::Request::builder().method(method).uri(uri);
    if origin {
        b = b.header("Origin", "https://evil.example.com");
    }
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if let Some(a) = authorization {
        b = b.header(header::AUTHORIZATION, a);
    }
    if body.is_some() {
        b = b.header(header::CONTENT_TYPE, "application/json");
    }
    for (name, value) in extra_headers {
        b = b.header(*name, *value);
    }
    let wire = body.map_or_else(axum::body::Body::empty, |s| {
        axum::body::Body::from(s.to_string())
    });
    let res = app.oneshot(b.body(wire).unwrap()).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

/// GET with extra headers (single `Range` or `Host` for tests).
pub(crate) async fn get_with_headers(
    app: Router,
    uri: &str,
    cookie: Option<&str>,
    extra_headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Vec<u8>) {
    on_req_with_headers(app, "GET", uri, false, cookie, None, None, extra_headers).await
}

/// GET with a single `Range` header (reader Range tests).
pub(crate) async fn get_with_range(
    app: Router,
    uri: &str,
    cookie: Option<&str>,
    range: &str,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    get_with_headers(app, uri, cookie, &[("range", range)]).await
}

/// [`on_req`] with a synthesized `Bearer` header from the token parts.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn oneshot(
    app: Router,
    method: &str,
    uri: &str,
    origin: bool,
    cookie: Option<&str>,
    bearer: Option<&str>,
    body: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let auth = bearer.map(|t| format!("Bearer {t}"));
    on_req(app, method, uri, origin, cookie, auth.as_deref(), body).await
}

pub(crate) async fn get(app: Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    oneshot(app, "GET", uri, false, None, None, None).await
}

pub(crate) async fn get_with_cookie(
    app: Router,
    uri: &str,
    cookie: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    oneshot(app, "GET", uri, false, cookie, None, None).await
}

pub(crate) async fn get_with_auth(
    app: Router,
    uri: &str,
    cookie: Option<&str>,
    bearer: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    oneshot(app, "GET", uri, false, cookie, bearer, None).await
}

pub(crate) async fn post_json(
    app: Router,
    uri: &str,
    cookie: Option<&str>,
    json: &str,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    oneshot(app, "POST", uri, false, cookie, None, Some(json)).await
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
    oneshot(app, method, uri, false, cookie, bearer, body).await
}

/// Request with an explicit `Authorization` value (any scheme: Basic,
/// Bearer, malformed) instead of the synthesized bearer header.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_with_authorization(
    app: Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    authorization: Option<&str>,
    body: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    on_req(app, method, uri, false, cookie, authorization, body).await
}

pub(crate) async fn get_with_origin(app: Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    oneshot(app, "GET", uri, true, None, None, None).await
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
    db_app_with_roots(https_enforced, vec![]).await
}

pub(crate) async fn db_app_with_roots(
    https_enforced: bool,
    allowed_roots: Vec<std::path::PathBuf>,
) -> (tempfile::TempDir, lgl_storage::Db, Router) {
    let dir = tempfile::tempdir().unwrap();
    let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
        .await
        .unwrap();
    let state = AppState::with_db_roots(
        dir.path().to_path_buf(),
        db.clone(),
        https_enforced,
        allowed_roots,
    );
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
