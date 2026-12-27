//! OPDS 1.2 Atom feeds on the same SQL policy as the REST layer
//! (`visible_collections` / acquisition visibility rule; invisible and
//! nonexistent uuids are the identical 404 `problem+json`). Pages use
//! `limit`/`offset` like `GET /api/v1/books` (default 50, max 200,
//! filter before paginate; `totalResults` is the post-filter total).
//!
//! Entry `<link>`s point at the existing download/cover handlers, so
//! per-file and cover-provenance checks stay the single enforcement
//! point (no new authz here). Links carry no secret; names are
//! basenames only and every interpolated string is XML-escaped. Feeds
//! are `application/atom+xml`; errors stay `application/problem+json`.
//!
//! Auth: session cookie, Bearer, or Basic. A presented `Authorization`
//! header takes precedence over the cookie and fails closed (mirroring
//! `authenticated_user`). All 401s carry `WWW-Authenticate: Basic
//! realm="lgl", Bearer`. Basic is allowed only behind TLS or with the
//! LAN opt-in, refused with 401 before any password work otherwise;
//! passwords are never logged. Basic attempts share the login rate
//! limiter (per-IP + per-account).

use crate::errors::{db_unavailable, internal_error, problem};
use crate::session::authenticated_user;
use crate::state::AppState;
use axum::{
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};

const OPDS_REALM: &str = "lgl";

pub(crate) fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

pub(crate) fn opds_mime_for_format(format: &str) -> &'static str {
    match format {
        "epub" => "application/epub+zip",
        "mobi" => "application/x-mobipocket-ebook",
        // AZW3 is a MOBI container; this is only the OPDS type hint.
        _ => "application/x-mobipocket-ebook",
    }
}

pub(crate) fn now_rfc3339() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .expect("fixed-width datetime always formats")
}

pub(crate) fn atom_response(xml: String) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/atom+xml; charset=utf-8"),
    );
    (StatusCode::OK, headers, xml).into_response()
}

pub(crate) fn www_authenticate_value() -> HeaderValue {
    HeaderValue::from_str(&format!("Basic realm=\"{OPDS_REALM}\", Bearer"))
        .expect("realm is static-shape")
}

pub(crate) fn opds_unauthenticated() -> Response {
    let mut resp = problem(
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
        "authentication required",
    );
    resp.headers_mut()
        .insert(header::WWW_AUTHENTICATE, www_authenticate_value());
    resp
}

pub(crate) fn with_opds_challenge(resp: Response) -> Response {
    if resp.status() != StatusCode::UNAUTHORIZED {
        return resp;
    }
    let mut resp = resp;
    resp.headers_mut()
        .insert(header::WWW_AUTHENTICATE, www_authenticate_value());
    resp
}

pub(crate) fn has_basic_scheme(headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(char::is_whitespace))
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
}

pub(crate) fn basic_allowed(state: &AppState) -> bool {
    state.https_enforced || state.allow_basic_over_http_lan
}

pub(crate) fn parse_basic_credentials(value: &str) -> Option<(String, String)> {
    let (scheme, token) = value.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let token = token.trim();
    if token.is_empty() || token.chars().any(char::is_whitespace) {
        return None;
    }
    let decoded = BASE64_STANDARD.decode(token).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let (username, password) = text.split_once(':')?;
    if username.is_empty() {
        return None;
    }
    Some((username.to_string(), password.to_string()))
}

/// Authenticate a protected OPDS route (cookie, Bearer, or Basic).
/// Non-Basic requests delegate to
/// [`crate::session::authenticated_user`] verbatim.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn opds_authenticated_user(
    state: &AppState,
    headers: &HeaderMap,
    ip: &str,
) -> Result<lgl_auth::AuthnContext, Response> {
    if has_basic_scheme(headers) {
        // Transport guard first: refuse plain-HTTP Basic before password work.
        if !basic_allowed(state) {
            return Err(opds_unauthenticated());
        }
        let value = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        let Some((username, password)) = parse_basic_credentials(value) else {
            return Err(opds_unauthenticated());
        };
        let account = crate::state::account_key(&username);
        if state.login_guard_check(ip, &account).is_some() {
            return Err(opds_unauthenticated());
        }
        let db = state.db.as_ref().ok_or_else(db_unavailable)?;
        let authz = lgl_auth::DbAuthz::new(db.clone());
        match authz
            .authenticate(lgl_auth::Presented::Basic {
                username: username.clone(),
                password,
            })
            .await
        {
            Ok(ctx) => {
                state.login_guard_record_success(&account);
                Ok(ctx)
            }
            Err(lgl_auth::AuthError::InvalidCredentials | lgl_auth::AuthError::Disabled) => {
                state.login_guard_record_failure(ip, &account);
                Err(opds_unauthenticated())
            }
            Err(lgl_auth::AuthError::InvalidInput(_)) => Err(opds_unauthenticated()),
            Err(e) => {
                tracing::warn!(error = %e, "opds basic authentication failed");
                Err(internal_error())
            }
        }
    } else {
        authenticated_user(state, headers)
            .await
            .map_err(with_opds_challenge)
    }
}
