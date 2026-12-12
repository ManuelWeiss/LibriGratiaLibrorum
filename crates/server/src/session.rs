//!
//! Session cookie + bearer-token authentication (`authenticated_user`).
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use std::net::SocketAddr;

use crate::dto_books::BookListQuery;
use crate::errors::{
    db_unavailable, internal_error, parse_pagination, query_params, require_write_scope,
    unauthenticated,
};
use crate::state::AppState;

const SESSION_COOKIE: &str = "lgl_session";
const SESSION_COOKIE_MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;

// ---- session cookie helpers ----

pub(crate) fn session_secret(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    raw.split(';').find_map(|part| {
        let part = part.trim();
        let (name, value) = part.split_once('=')?;
        if name == SESSION_COOKIE && !value.is_empty() {
            Some(value.to_string())
        } else {
            None
        }
    })
}

pub(crate) fn set_session_cookie(secret: &str, https_enforced: bool) -> HeaderValue {
    let mut v = format!(
        "{SESSION_COOKIE}={secret}; HttpOnly; Path=/; SameSite=Lax; Max-Age={SESSION_COOKIE_MAX_AGE_SECS}"
    );
    if https_enforced {
        v.push_str("; Secure");
    }
    HeaderValue::from_str(&v).expect("cookie value is static-shape")
}

pub(crate) fn clear_session_cookie(https_enforced: bool) -> HeaderValue {
    let mut v = format!(
        "{SESSION_COOKIE}=; HttpOnly; Path=/; SameSite=Lax; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT"
    );
    if https_enforced {
        v.push_str("; Secure");
    }
    HeaderValue::from_str(&v).expect("cookie value is static-shape")
}

pub(crate) fn client_ip(connect: &ConnectInfo<SocketAddr>) -> String {
    connect.0.ip().to_string()
}

/// Which credential a request presented. An `Authorization` header, when
/// present at all, is the request's credential: it is never silently
/// downgraded to the cookie (precedence is bearer-over-cookie, fail
/// closed on anything that is not a well-formed `Bearer <token>`).
enum PresentedCredential {
    None,
    Malformed,
    Session(String),
    Bearer(String),
}

fn presented_credential(headers: &HeaderMap) -> PresentedCredential {
    if let Some(value) = headers.get(header::AUTHORIZATION) {
        let Ok(value) = value.to_str() else {
            return PresentedCredential::Malformed;
        };
        let Some((scheme, token)) = value.split_once(char::is_whitespace) else {
            return PresentedCredential::Malformed;
        };
        if !scheme.eq_ignore_ascii_case("bearer") {
            return PresentedCredential::Malformed;
        }
        let token = token.trim();
        if token.is_empty() || token.chars().any(char::is_whitespace) {
            return PresentedCredential::Malformed;
        }
        return PresentedCredential::Bearer(token.to_string());
    }
    match session_secret(headers) {
        Some(secret) => PresentedCredential::Session(secret),
        None => PresentedCredential::None,
    }
}

/// Authenticate and load the database reference in one step for
/// handlers whose first step is authentication followed immediately by
/// the database check (same 401-then-503 order as calling the two
/// helpers in sequence).
pub(crate) async fn authenticated_db(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(lgl_auth::AuthnContext, lgl_storage::Db), Response> {
    let ctx = authenticated_user(state, headers).await?;
    let db = state.db.clone().ok_or_else(db_unavailable)?;
    Ok((ctx, db))
}

/// The database reference or the uniform 503 (same shape for every
/// handler: `db_unavailable()` when the server has no database).
pub(crate) fn db_ref(state: &AppState) -> Result<&lgl_storage::Db, Response> {
    state.db.as_ref().ok_or_else(db_unavailable)
}

/// Authenticate and require the `write` scope in one step for
/// state-changing handlers (same 401 order as
/// [`authenticated_user`] then [`require_write_scope`]).
pub(crate) async fn authenticated_writer(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<lgl_auth::AuthnContext, Response> {
    let ctx = authenticated_user(state, headers).await?;
    require_write_scope(&ctx)?;
    Ok(ctx)
}

/// Authenticate, extract + clamp `limit`/`offset`, and load the
/// database reference for the paginated BookListQuery listings (same
/// 401 → 400 → 503 order as the three steps in sequence).
pub(crate) async fn authenticated_page(
    state: &AppState,
    headers: &HeaderMap,
    query: Result<axum::extract::Query<BookListQuery>, axum::extract::rejection::QueryRejection>,
    log: &'static str,
    message: &'static str,
) -> Result<(lgl_auth::AuthnContext, lgl_storage::Db, (i64, i64)), Response> {
    let ctx = authenticated_user(state, headers).await?;
    let params = query_params(query, log, message)?;
    let page = parse_pagination(params.limit, params.offset);
    let db = state.db.clone().ok_or_else(db_unavailable)?;
    Ok((ctx, db, page))
}

/// Authenticate, require the `write` scope, and load the database
/// reference in one step for handlers with no request body between
/// those checks (the handful of single-object write handlers).
pub(crate) async fn authenticated_writer_db(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(lgl_auth::AuthnContext, lgl_storage::Db), Response> {
    let ctx = authenticated_writer(state, headers).await?;
    let db = state.db.clone().ok_or_else(db_unavailable)?;
    Ok((ctx, db))
}

/// Authenticate a protected route: session cookie **or**
/// `Authorization: Bearer lgl_...` (verified by `lgl-auth`:
/// prefix+hash at rest, expiry, immediate-revoke, throttled
/// `last_used_at`). Bearer scope may only narrow the owner's rights:
/// a token without the `read` scope is out of scope here and fails as
/// the identical 401, as do invalid/expired/revoked tokens and
/// disabled owners. Collection rights are re-checked in SQL per
/// request, so revoking a grant or disabling a user takes effect on
/// the very next request for tokens exactly as for sessions.
pub(crate) async fn authenticated_user(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<lgl_auth::AuthnContext, Response> {
    let presented = match presented_credential(headers) {
        PresentedCredential::None | PresentedCredential::Malformed => {
            return Err(unauthenticated());
        }
        PresentedCredential::Session(secret) => lgl_auth::Presented::SessionCookie(secret),
        PresentedCredential::Bearer(token) => lgl_auth::Presented::BearerToken(token),
    };
    let is_bearer = matches!(presented, lgl_auth::Presented::BearerToken(_));
    let db = state.db.as_ref().ok_or_else(db_unavailable)?;
    let authz = lgl_auth::DbAuthz::new(db.clone());
    match authz.authenticate(presented).await {
        Ok(ctx) => {
            let in_scope = match &ctx.token_scopes {
                // Sessions and (non-HTTP) Basic auth carry full user rights.
                None => true,
                Some(scopes) => scopes.iter().any(|s| s == "read"),
            };
            if in_scope {
                Ok(ctx)
            } else {
                Err(unauthenticated())
            }
        }
        // Disabled and invalid/expired/revoked credentials are
        // indistinguishable over HTTP: no account-state enumeration.
        // A token row with corrupt scopes (`InvalidInput`) is an
        // invalid token, not a server error: fail closed as 401.
        Err(lgl_auth::AuthError::InvalidCredentials | lgl_auth::AuthError::Disabled) => {
            Err(unauthenticated())
        }
        Err(lgl_auth::AuthError::InvalidInput(_)) if is_bearer => Err(unauthenticated()),
        Err(e) => {
            tracing::warn!(error = %e, "authentication failed");
            Err(internal_error())
        }
    }
}
