//!
//! Auth endpoints: login / logout / me (cookie sessions).
use axum::Json;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use lgl_api::ProblemDetails;
use std::net::SocketAddr;

use crate::dto_auth::{CurrentUser, LoginRequest};
use crate::errors::{db_unavailable, internal_error, problem};
use crate::session::{
    authenticated_user, clear_session_cookie, client_ip, session_secret, set_session_cookie,
};
use crate::state::{AppState, account_key};

async fn current_user_body(
    state: &AppState,
    ctx: &lgl_auth::AuthnContext,
) -> Result<CurrentUser, Response> {
    let db = state.db.as_ref().ok_or_else(db_unavailable)?;
    let row = db.get_user(ctx.user_id).await.map_err(|e| {
        tracing::warn!(error = %e, "current user lookup failed");
        internal_error()
    })?;
    let role = match ctx.role {
        lgl_auth::Role::Admin => "admin",
        lgl_auth::Role::User => "user",
    };
    Ok(CurrentUser {
        username: ctx.username.clone(),
        role: role.to_string(),
        display_name: row.display_name,
    })
}

// ---- auth endpoints ----

#[utoipa::path(
    post,
    path = "/api/v1/auth/login",
    tag = "auth",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Session created; cookie set (HttpOnly, SameSite=Lax, rotation)", body = CurrentUser),
        (status = 400, description = "Invalid request body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Invalid credentials (unknown user and wrong password are identical)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "Rate limited (per-IP and per-account)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "Database unavailable", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn login(
    State(state): State<AppState>,
    connect: ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<LoginRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(req) = match body {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "login request body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    // Usernames are 1-64 chars at creation (CLI `user_add`), so any
    // other length can never name an account. Answer the identical
    // 401 before the rate-limiter key and the dummy argon2 verify:
    // a hostile multi-MB username must not become a limiter key nor
    // burn a password verification, and a 400/401 distinction here
    // would leak nothing (no real account has such a name).
    // Passwords longer than 64 chars likewise answer the identical
    // 401 before the limiter key and dummy verify (fuzz-leftovers F1):
    // a hostile multi-MB password must not burn an argon2 verification.
    if req.username.is_empty()
        || req.username.chars().count() > 64
        || req.password.chars().count() > 64
    {
        return problem(
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
            "invalid credentials",
        );
    }
    let ip = client_ip(&connect);
    let account = account_key(&req.username);
    if let Some(retry_after) = state.login_guard_check(&ip, &account) {
        let mut resp = problem(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "too many login attempts, try again later",
        );
        resp.headers_mut().insert(
            header::RETRY_AFTER,
            HeaderValue::from_str(&retry_after.to_string()).expect("retry-after is numeric"),
        );
        return resp;
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let authz = lgl_auth::DbAuthz::new(db.clone());
    let ctx = match authz
        .authenticate(lgl_auth::Presented::Basic {
            username: req.username.clone(),
            password: req.password.clone(),
        })
        .await
    {
        Ok(ctx) => ctx,
        // Unknown user, wrong password, and disabled accounts share one
        // generic failure (dummy verify inside `auth` keeps timing similar).
        Err(lgl_auth::AuthError::InvalidCredentials | lgl_auth::AuthError::Disabled) => {
            state.login_guard_record_failure(&ip, &account);
            return problem(
                StatusCode::UNAUTHORIZED,
                "invalid_credentials",
                "invalid credentials",
            );
        }
        Err(e) => {
            tracing::warn!(error = %e, "login authentication failed");
            return internal_error();
        }
    };
    // Rotate on login: destroy any session this client already presented.
    if let Some(old) = session_secret(&headers) {
        let _ = lgl_auth::delete_session_by_secret(db, &old).await;
    }
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let secret =
        match lgl_auth::create_session_for_user(db, ctx.user_id, user_agent.as_deref()).await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(error = %e, "session creation failed");
                return internal_error();
            }
        };
    state.login_guard_record_success(&account);
    let user = match current_user_body(&state, &ctx).await {
        Ok(u) => u,
        Err(resp) => {
            let _ = lgl_auth::delete_session_by_secret(db, &secret).await;
            return resp;
        }
    };
    let mut resp = Json(user).into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        set_session_cookie(&secret, state.https_enforced),
    );
    resp
}

#[utoipa::path(
    post,
    path = "/api/v1/auth/logout",
    tag = "auth",
    responses(
        (status = 204, description = "Session destroyed; cookie cleared"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    // Logout is a protected route: any valid credential authenticates it.
    // A session cookie is destroyed server-side; a bearer token has no
    // session to destroy, so logout is a no-op for it and the token
    // stays valid (revocation is owned by `lgl token`, CLI).
    if let Err(resp) = authenticated_user(&state, &headers).await {
        return resp;
    }
    // Bearer precedence (see `presented_credential`): when an
    // Authorization header was presented, the cookie is ignored, so
    // only destroy a session when no Authorization header was sent.
    if headers.get(header::AUTHORIZATION).is_none()
        && let Some(secret) = session_secret(&headers)
    {
        let db = match state.db.as_ref() {
            Some(db) => db,
            None => return db_unavailable(),
        };
        if let Err(e) = lgl_auth::delete_session_by_secret(db, &secret).await {
            tracing::warn!(error = %e, "session deletion failed");
            return internal_error();
        }
    }
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        clear_session_cookie(state.https_enforced),
    );
    resp
}

#[utoipa::path(
    get,
    path = "/api/v1/auth/me",
    tag = "auth",
    responses(
        (status = 200, description = "Current user", body = CurrentUser),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
pub(crate) async fn me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    match current_user_body(&state, &ctx).await {
        Ok(user) => Json(user).into_response(),
        Err(resp) => resp,
    }
}
