//! Isolated reader origin (Phase 4 slice 2, plan §12 item 1).
//!
//! **Approach: Host-header routing on the single listener.** The
//! same process serves both origins; the request `Host` header
//! decides which one answers. A browser origin is
//! `scheme + host + port`, so `reader.example.com` (or
//! `localhost` vs `127.0.0.1` in dev) is a *different origin*
//! from the app host even on the same socket — and cookies are
//! host-scoped (ports are ignored by cookie scoping), so the app
//! session cookie is never sent to, nor set for, the reader host.
//! A reverse proxy (plan §14.7 `host`-routing gate) routes both
//! hosts to this backend; no second listener is needed.
//!
//! **Tradeoffs (documented choice).** A second listener on a
//! different port alone would *not* isolate cookies (same host ⇒
//! shared cookies), and a port-443 listener for
//! `reader.example.com` needs root. Host routing reuses one
//! listener and isolates by hostname, which is the browser's
//! actual partition. Cost: the operator must make the two hosts
//! resolve distinctly (DNS/proxy or `localhost` vs `127.0.0.1`);
//! a bare-metal install that cannot do so gets the warned
//! same-origin dev fallback (`/reader-frame.html`), never the
//! shipped default. The reader host serves *only* the epub.js
//! reader document + its hashed assets (`/reader`, `/assets/*`);
//! every other path (including `/api/*`, `/opds`, `/openapi.json`,
//! `/healthz`) is the identical `404` here — the reader origin
//! carries no privileged API (plan §12), so even a stolen bearer
//! would never be exercised from reader-origin script.
//!
//! **Book bytes: parent `postMessage`, whole file (Slice 1 contract
//! kept).** The cookie-authed parent still fetches
//! `/api/v1/.../content` same-origin and `postMessage`s the
//! `ArrayBuffer` to the iframe; the reader document accepts only
//! messages whose source is its parent window (opaque-origin
//! sandbox, so `origin` checks cannot work — see
//! `src/reader_main.ts`). No single-use token table is added:
//! nothing to expire, revoke, store, or log, and the reader
//! origin stays credential-free. Tradeoff (noted): the whole
//! EPUB is buffered twice (parent + iframe) — fine for typical
//! books, heavy for very large ones; `Range` (sibling endpoint,
//! same slice) is the escape hatch for a later direct-fetch
//! design. `postMessage` sends one whole-file `ArrayBuffer`
//! (chunking adds ordering/assembly state without removing the
//! buffering); the size tradeoff is documented, not engineered
//! away in this slice.
//!
//! **EPUB scripts.** epub.js sanitises book HTML (script tags
//! stripped; its book-content iframe is `sandbox`
//! `allow-same-origin` *without* `allow-scripts`, and the reader
//! never sets `allowScriptedContent`). The reader CSP's
//! `script-src 'self'` is defense in depth: any script smuggled
//! through would still be blocked. `img/media/font-src 'self'
//! blob:` (fonts also `data:`) allow epub.js's in-memory blobs
//! while denying every external host.
//!
//! **Module CORS.** The reader bundle is loaded as an ES module
//! from the opaque sandboxed origin, which browsers fetch in
//! CORS-mode: without `Access-Control-Allow-Origin` the script is
//! blocked (the dev-fallback frame avoids this with a classic
//! script). Static bundle responses therefore carry
//! `Access-Control-Allow-Origin: *` (no credentials — the bundle
//! is public static, and `/api/*` on this origin stays `404`
//! without CORS). This `*` is scoped to the reader origin's
//! allowlisted statics only, never to the app/API surface.

use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::state::AppState;

/// Normalised authority of an `http(s)` base URL (lowercased,
/// default port stripped, userinfo/path dropped), or `None` when
/// it is not an http(s) URL. Reused for the reader host match and
/// for the app-origin `frame-ancestors` value.
pub(crate) fn normalised_authority(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let (scheme, rest) = if let Some(r) = lower.strip_prefix("http://") {
        ("http", r)
    } else {
        let r = lower.strip_prefix("https://")?;
        ("https", r)
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Drop userinfo (never valid here; fail closed if present).
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if authority.is_empty() {
        return None;
    }
    // Strip a default port ( Host omits it for the scheme ).
    let authority = match (scheme, authority.rsplit(':').next()) {
        ("http", Some("80")) => authority
            .rsplit_once(':')
            .map(|(h, _)| h)
            .unwrap_or(authority),
        ("https", Some("443")) => authority
            .rsplit_once(':')
            .map(|(h, _)| h)
            .unwrap_or(authority),
        _ => authority,
    };
    Some((scheme.to_string(), authority.to_string()))
}

/// `true` when the request's `Host` names the configured reader
/// origin. `None` (dev fallback) never matches — every request is
/// the app origin then. Comparison is case-insensitive on the
/// normalised authority (default port stripped on both sides).
pub(crate) fn is_reader_host(headers: &HeaderMap, reader_base_url: Option<&str>) -> bool {
    let Some(raw) = reader_base_url else {
        return false;
    };
    let Some((scheme, authority)) = normalised_authority(raw) else {
        return false;
    };
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let host = host.trim().to_ascii_lowercase();
    // Strip a default port from Host for the reader scheme.
    let host = match (scheme.as_str(), host.rsplit(':').next()) {
        ("http", Some("80")) => host
            .rsplit_once(':')
            .map(|(h, _)| h.to_string())
            .unwrap_or(host),
        ("https", Some("443")) => host
            .rsplit_once(':')
            .map(|(h, _)| h.to_string())
            .unwrap_or(host),
        _ => host,
    };
    host == authority
}

/// `frame-ancestors` value: the app origin when `base_url` is a
/// valid http(s) origin, else `'self'` (same-config documented
/// fallback — see module docs; set `base_url` for cross-host).
pub(crate) fn app_frame_ancestors(base_url: Option<&str>) -> String {
    let Some(raw) = base_url else {
        return "'self'".to_string();
    };
    let Some((scheme, authority)) = normalised_authority(raw) else {
        return "'self'".to_string();
    };
    if authority.is_empty() {
        return "'self'".to_string();
    }
    format!("{scheme}://{authority}")
}

pub(crate) fn reader_csp(base_url: Option<&str>) -> String {
    // Inline rendering (see `src/reader_main.ts`): no nested
    // frames, so `frame-src` stays covered by `default-src 'self'`.
    format!(
        "default-src 'self'; img-src 'self' blob:; media-src 'self' blob:; font-src 'self' blob: data:; script-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors {}; base-uri 'self'; form-action 'none'; connect-src 'none'",
        app_frame_ancestors(base_url)
    )
}

/// App-origin CSP (the `if_not_present` default in `app.rs`).
/// `frame-src 'self'` covers the dev-fallback frame; the isolated
/// reader origin is added when configured, so the app page may
/// embed the cross-origin reader iframe. Unset/invalid
/// `reader_base_url` means dev-fallback only (`'self'`).
pub(crate) fn app_csp(reader_base_url: Option<&str>) -> String {
    match reader_base_url.and_then(|raw| {
        let (scheme, authority) = normalised_authority(raw)?;
        if authority.is_empty() {
            None
        } else {
            Some(format!("{scheme}://{authority}"))
        }
    }) {
        Some(origin) => {
            format!("default-src 'self'; frame-ancestors 'none'; frame-src 'self' {origin}")
        }
        None => "default-src 'self'; frame-ancestors 'none'".to_string(),
    }
}

pub(crate) fn reader_x_frame_options(base_url: Option<&str>) -> String {
    let ancestors = app_frame_ancestors(base_url);
    if ancestors == "'self'" {
        "SAMEORIGIN".to_string()
    } else {
        format!("ALLOW-FROM {ancestors}")
    }
}

/// Reader-host allowlist: the reader document plus its hashed
/// assets. Everything else is `404` on this origin.
pub(crate) fn is_reader_path(path: &str) -> bool {
    matches!(path, "/reader" | "/reader/" | "/reader.html") || path.starts_with("/assets/")
}

/// Stamp the reader CSP + legacy framing header on a response.
/// The global `if_not_present` layers (`app.rs`) then leave these
/// values alone on the reader origin only.
fn stamp_reader_headers(headers: &mut HeaderMap, base_url: Option<&str>) {
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_str(&reader_csp(base_url)).expect("csp is static-shape"),
    );
    headers.insert(
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_str(&reader_x_frame_options(base_url)).expect("xfo is static-shape"),
    );
}

/// Static reader bundle CORS. ES-module scripts loaded from an
/// opaque sandboxed origin (`allow-scripts` only) are CORS-mode and
/// are blocked without `Access-Control-Allow-Origin` (same reason
/// the dev-fallback frame uses a classic script — see
/// `frontend/public/reader-frame.html`). The bundle is public
/// static (no credentials, no API data — `/api/*` on this origin
/// is `404` without CORS), so `*` is safe here and nowhere else.
fn stamp_reader_cors(headers: &mut HeaderMap) {
    headers.insert(
        HeaderName::from_static("access-control-allow-origin"),
        HeaderValue::from_static("*"),
    );
}

pub(crate) fn reader_not_found(base_url: Option<&str>) -> Response {
    let mut resp = crate::errors::not_found_response();
    stamp_reader_headers(resp.headers_mut(), base_url);
    resp
}

/// Placeholder served when `frontend/dist` has no `reader.html`
/// (clean-checkout placeholder builds without Node). Never the
/// real epub.js reader — the real bundle is a build artifact; this
/// keeps the origin's headers provable in `cargo test` alone.
const READER_PLACEHOLDER_HTML: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\" /><title>Reader</title></head><body><main><p>Reader placeholder — build the frontend (npm run build) to enable epub.js.</p></main></body></html>";

/// Fallback for the reader origin (invoked from
/// [`crate::frontend::fallback`] when the `Host` matches). Only
/// the allowlisted paths are served; anything else is `404`, and
/// no response here ever sets a cookie (there is no login surface
/// on this origin).
pub(crate) async fn fallback_reader(state: AppState, req: Request<Body>) -> Response {
    let base_url = state.base_url.as_deref();
    let path = req.uri().path().to_string();
    let head = req.method() == Method::HEAD;
    if req.method() != Method::GET && !head {
        return reader_not_found(base_url);
    }
    if !is_reader_path(&path) {
        return reader_not_found(base_url);
    }
    // `/reader` (and `/reader/`) mean the document itself.
    if matches!(path.as_str(), "/reader" | "/reader/" | "/reader.html") {
        if let Some(file) = crate::frontend::lookup("reader.html") {
            let len = file.data.len();
            let mut headers = HeaderMap::new();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static(crate::frontend::mime_for("reader.html")),
            );
            headers.insert(
                header::CONTENT_LENGTH,
                HeaderValue::from_str(&len.to_string()).expect("len is numeric"),
            );
            stamp_reader_headers(&mut headers, base_url);
            stamp_reader_cors(&mut headers);
            let body = if head {
                Body::empty()
            } else {
                Body::from(file.data.into_owned())
            };
            return (StatusCode::OK, headers, body).into_response();
        }
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        headers.insert(
            header::CONTENT_LENGTH,
            HeaderValue::from_str(&READER_PLACEHOLDER_HTML.len().to_string())
                .expect("len is numeric"),
        );
        stamp_reader_headers(&mut headers, base_url);
        stamp_reader_cors(&mut headers);
        let body = if head {
            Body::empty()
        } else {
            Body::from(READER_PLACEHOLDER_HTML)
        };
        return (StatusCode::OK, headers, body).into_response();
    }
    // `/assets/*`: the hashed reader bundle. Missing is `404`.
    let rel = path.trim_start_matches('/');
    match crate::frontend::lookup(rel) {
        Some(file) => {
            let len = file.data.len();
            let mut headers = HeaderMap::new();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static(crate::frontend::mime_for(rel)),
            );
            headers.insert(
                header::CONTENT_LENGTH,
                HeaderValue::from_str(&len.to_string()).expect("len is numeric"),
            );
            stamp_reader_headers(&mut headers, base_url);
            stamp_reader_cors(&mut headers);
            let body = if head {
                Body::empty()
            } else {
                Body::from(file.data.into_owned())
            };
            (StatusCode::OK, headers, body).into_response()
        }
        None => reader_not_found(base_url),
    }
}
