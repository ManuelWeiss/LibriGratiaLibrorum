//! Embedded read-only web UI (`frontend/`, embedded at compile time).
//!
//! - `GET /` + hashed assets get the correct `Content-Type`; the global
//!   `nosniff` + `private, no-store` layers apply.
//! - SPA fallback: other non-`/api/*` `GET`/`HEAD` paths serve
//!   `index.html` so client routes survive refresh/deep links.
//! - `/api/*` (and non-`GET`/`HEAD`) never get HTML: `/api/*` keeps the
//!   API's `problem+json` 404 ([`crate::errors::not_found_response`]).
//! - Embed lookup is exact-match only, so crafted paths (`..`, encoded
//!   separators, absolute paths) fall through to the index: there is no
//!   filesystem serving of arbitrary paths.
//! - Same-origin assets only (no inline), so the global CSP
//!   (`default-src 'self'; frame-ancestors 'none'`) permits the app. The
//!   frontend never stores credentials (HttpOnly cookie only).
//!
//! Without a frontend build, `build.rs` embeds a placeholder so `cargo
//! build` stays green on a clean checkout without Node.

use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
};

use crate::state::AppState;
use rust_embed::{EmbeddedFile, RustEmbed};

#[derive(Debug, RustEmbed)]
#[folder = "../../frontend/dist"]
struct FrontendAssets;

/// Exact-match asset lookup (rust-embed keys may or may not carry the
/// leading `/`, so both forms are tried; both stay inside the embed).
/// Shared by the app SPA and reader origin, distinguished by `Host`.
pub(crate) fn lookup(rel: &str) -> Option<EmbeddedFile> {
    let rel = rel.trim_start_matches('/');
    FrontendAssets::get(rel).or_else(|| FrontendAssets::get(&format!("/{rel}")))
}

/// `Content-Type` for Vite-emitted extensions; unknown extensions fall
/// back to `application/octet-stream` (+ global `nosniff`).
pub(crate) fn mime_for(path: &str) -> &'static str {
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
    // The dev-fallback reader frame is the one page that must be
    // frameable (same-origin parent only): keep it with
    // `frame-ancestors 'self'` despite the app's `'none'` default.
    if name == "reader-frame.html" {
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'self'; frame-ancestors 'self'"),
        );
    }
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

/// The router fallback (only reached when no API route matched). A
/// reader-origin `Host` serves the reader document/assets; otherwise
/// the SPA for non-API reads and the API's `problem+json` 404.
pub async fn fallback(State(state): State<AppState>, req: Request<Body>) -> Response {
    if crate::reader_origin::is_reader_host(req.headers(), state.reader_base_url.as_deref()) {
        return crate::reader_origin::fallback_reader(state, req).await;
    }
    let path = req.uri().path().to_string();
    if is_api_path(&path) {
        return crate::errors::not_found_response();
    }
    let head = req.method() == Method::HEAD;
    if req.method() != Method::GET && !head {
        return crate::app::not_found().await;
    }
    // On the app host `/reader*` is the SPA route, never the isolated
    // bundle (the reader document lives only on the reader origin).
    if matches!(path.as_str(), "/reader" | "/reader/" | "/reader.html") {
        match lookup("index.html") {
            Some(index) => return serve_asset("index.html", index, head),
            None => {
                tracing::error!("serving frontend: embedded index.html missing");
                return (StatusCode::INTERNAL_SERVER_ERROR, "frontend not built").into_response();
            }
        }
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
