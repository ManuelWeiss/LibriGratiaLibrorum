//!
//! Session cookie + bearer-token authentication (`authenticated_user`).
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use std::net::SocketAddr;

use crate::errors::{db_unavailable, internal_error, unauthenticated};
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
