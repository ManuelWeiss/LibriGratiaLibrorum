//! Isolated reader origin: Host-header routing on one listener; reader serves only doc + hashed assets, else 404.
//! Book bytes via parent `postMessage` (whole file); reader accepts parent-window messages only, no credentials on reader origin.
//! Bundle CORS `*` is scoped to reader statics only; epub.js scripts blocked by sandbox + `script-src 'self'`.

use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::state::AppState;

/// Normalised authority of an `http(s)` base URL (lowercased, default port stripped), or `None`.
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
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if authority.is_empty() {
        return None;
    }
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

/// `true` when `Host` names the reader origin. `None` never matches.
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

/// `frame-ancestors`: app origin when `base_url` valid, else `'self'`.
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
    format!(
        "default-src 'self'; img-src 'self' blob:; media-src 'self' blob:; font-src 'self' blob: data:; script-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors {}; base-uri 'self'; form-action 'none'; connect-src 'none'",
        app_frame_ancestors(base_url)
    )
}

/// App-origin CSP; reader origin added when configured, else `'self'` only.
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

/// Reader-host allowlist: reader doc + hashed assets; everything else 404.
pub(crate) fn is_reader_path(path: &str) -> bool {
    matches!(path, "/reader" | "/reader/" | "/reader.html") || path.starts_with("/assets/")
}

/// Stamp reader CSP + framing header (reader origin only).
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

/// Static reader bundle CORS (`*`; public static, no credentials, `/api/*` stays 404).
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

/// Placeholder when `frontend/dist` lacks `reader.html` (never the real epub.js bundle).
const READER_PLACEHOLDER_HTML: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\" /><title>Reader</title></head><body><main><p>Reader placeholder — build the frontend (npm run build) to enable epub.js.</p></main></body></html>";

/// Reader-origin fallback: only allowlisted paths served, never sets a cookie.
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
