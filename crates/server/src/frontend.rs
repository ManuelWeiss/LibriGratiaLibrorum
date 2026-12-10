//! Embedded read-only web UI (frontend slice 1).
//!
//! The built SPA (`frontend/`, Vite + TypeScript) is embedded at compile
//! time with `rust-embed` over `frontend/dist` and served by the
//! router fallback mounted in [`crate::app::build_router`:
//!
//! - `GET /` and hashed assets (`/assets/*`) are served with the correct
//!   `Content-Type`; the global `nosniff` header layer applies (plus
//!   `Content-Length`). The global `private, no-store` cache policy also
//!   applies — hashed-asset caching is a later slice.
//! - SPA fallback: any other non-`/api/*` `GET`/`HEAD` path (e.g.
//!   `/books/{uuid}`, `/shelves/...`) serves `index.html` so client
//!   routes survive refresh and deep links.
//! - `/api/*` paths (and non-`GET`/`HEAD` requests) are never answered
//!   with HTML: `/api/*` keeps the API's `problem+json` 404, byte
//!   identical to [`crate::app::not_found_response`], so the API surface
//!   neither leaks nor collides with the SPA.
//! - Embed lookup is an exact match against the two committed roots
//!   (`index.html`, `robots.txt`, `assets/...`), so crafted paths
//!   (`..`, encoded separators, absolute paths) fall through to the
//!   index page and can never escape the embed: no filesystem serving
//!   of arbitrary paths exists here.
//! - `index.html` references only same-origin module scripts and
//!   stylesheets (never inline), so the global CSP
//!   `default-src 'self'; frame-ancestors 'none'` permits the app.
//!   The browser sends the `libris_session` HttpOnly cookie only — the
//!   frontend never stores credentials (plan §10.2).
//!
//! Building the UI: `npm --prefix frontend ci && npm --prefix frontend
//! run build && cargo build` (see `frontend/README.md`). Without a
//! frontend build, `build.rs` embeds the committed placeholder page so
//! `cargo build` stays green on a clean checkout without Node.

use axum::{
    body::Body,
    http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use rust_embed::{EmbeddedFile, RustEmbed};

#[derive(Debug, RustEmbed)]
#[folder = "../../frontend/dist"]
struct FrontendAssets;

/// Exact-match asset lookup. `rust-embed` keys may or may not carry the
/// leading `/` (prefix configuration differs across versions), so try
/// both forms; both resolve inside the embed only.
fn lookup(rel: &str) -> Option<EmbeddedFile> {
    let rel = rel.trim_start_matches('/');
    FrontendAssets::get(rel).or_else(|| FrontendAssets::get(&format!("/{rel}")))
}

/// `Content-Type` for the extensions Vite emits (plus public assets).
/// Unknown extensions fall back to `application/octet-stream`; the
/// global `nosniff` layer keeps browsers from sniffing them as HTML.
fn mime_for(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "webp" => "image/webp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn serve_asset(name: &str, file: EmbeddedFile, head: bool) -> Response {
    let len = file.data.len();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(mime_for(name)),
    );
    if let Ok(value) = HeaderValue::from_str(&len.to_string()) {
        headers.insert(header::CONTENT_LENGTH, value);
    }
    let body = if head {
        Body::empty()
    } else {
        Body::from(file.data.into_owned())
    };
    (StatusCode::OK, headers, body).into_response()
}

fn is_api_path(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/")
}

/// The router fallback: the only path that reaches here matched no API
/// route. Serve the SPA for non-API reads; keep the API's `problem+json`
/// 404 for everything else.
pub async fn fallback(req: Request<Body>) -> Response {
    let path = req.uri().path().to_string();
    if is_api_path(&path) {
        return crate::app::not_found_response();
    }
    let head = req.method() == Method::HEAD;
    if req.method() != Method::GET && !head {
        return crate::app::not_found().await;
    }
    let rel = path.trim_start_matches('/');
    if !rel.is_empty()
        && let Some(file) = lookup(rel)
    {
        return serve_asset(rel, file, head);
    }
    match lookup("index.html") {
        Some(index) => serve_asset("index.html", index, head),
        None => {
            tracing::error!("serving frontend: embedded index.html missing");
            (StatusCode::INTERNAL_SERVER_ERROR, "frontend not built").into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{AppState, build_router};
    use axum::body::to_bytes;
    use axum::extract::connect_info::MockConnectInfo;
    use std::net::SocketAddr;
    use tower::ServiceExt;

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

    async fn db_app() -> (tempfile::TempDir, libris_storage::Db, axum::Router) {
        let dir = tempfile::tempdir().unwrap();
        let db = libris_storage::Db::open(&dir.path().join("db.sqlite"))
            .await
            .unwrap();
        let state = AppState::with_db(dir.path().to_path_buf(), db.clone(), true);
        let app = build_router(state);
        let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
        (dir, db, app)
    }

    async fn seed_user(db: &libris_storage::Db, username: &str, password: &str) {
        let hash = libris_auth::hash_password(password).unwrap();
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
        assert!(text.contains("LibrisGratiaLibris"), "app title");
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
}
