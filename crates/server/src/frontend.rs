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
//!   identical to [`crate::errors::not_found_response`], so the API surface
//!   neither leaks nor collides with the SPA.
//! - Embed lookup is an exact match against the two committed roots
//!   (`index.html`, `robots.txt`, `assets/...`), so crafted paths
//!   (`..`, encoded separators, absolute paths) fall through to the
//!   index page and can never escape the embed: no filesystem serving
//!   of arbitrary paths exists here.
//! - `index.html` references only same-origin module scripts and
//!   stylesheets (never inline), so the global CSP
//!   `default-src 'self'; frame-ancestors 'none'` permits the app.
//!   The browser sends the `lgl_session` HttpOnly cookie only — the
//!   frontend never stores credentials (plan §10.2).
//!
//! Building the UI: `npm --prefix frontend ci && npm --prefix frontend
//! run build && cargo build` (see `frontend/README.md`). Without a
//! frontend build, `build.rs` embeds the committed placeholder page so
//! `cargo build` stays green on a clean checkout without Node.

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

/// Exact-match asset lookup. `rust-embed` keys may or may not carry the
/// leading `/` (prefix configuration differs across versions), so try
/// both forms; both resolve inside the embed only. Shared by the app
/// SPA and the isolated reader origin ([`crate::reader_origin`]): both
/// serve the same embedded `frontend/dist`, distinguished by `Host`.
pub(crate) fn lookup(rel: &str) -> Option<EmbeddedFile> {
    let rel = rel.trim_start_matches('/');
    FrontendAssets::get(rel).or_else(|| FrontendAssets::get(&format!("/{rel}")))
}

/// `Content-Type` for the extensions Vite emits (plus public assets).
/// Unknown extensions fall back to `application/octet-stream`; the
/// global `nosniff` layer keeps browsers from sniffing them as HTML.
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
    // The dev-fallback reader frame is the ONE embedded page that
    // must be frameable (by the same-origin parent only): the app
    // default `frame-ancestors 'none'` would block its own iframe.
    // `if_not_present` global CSP layer (app.rs) keeps this stricter
    // `frame-ancestors 'self'` framing policy for this file alone.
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

/// The router fallback: the only path that reaches here matched no API
/// route. When the request `Host` names the isolated reader origin,
/// the reader document/assets are served with reader headers (see
/// [`crate::reader_origin`]); otherwise the SPA for non-API reads,
/// keeping the API's `problem+json` 404 for everything else.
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
    // The epub.js reader document lives only on the reader origin:
    // on the app host `/reader*` is the SPA route (client router
    // ignores it and lands on the app), never the isolated bundle.
    // (`/reader-frame.html`, the dev-fallback placeholder, stays
    // served here — the parent loads it same-origin.)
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
