//! HTTP API (Phase 3).
//!
//! - `GET /healthz`: liveness, no DB touch.
//! - `GET /readyz`: opens `data_dir/db.sqlite` read-only via
//!   [`libris_storage::Db::open_read_only`] + `integrity_check`.
//! - `GET /openapi.json`: utoipa OpenAPI scaffold.
//! - `POST /api/v1/auth/login`, `POST /api/v1/auth/logout`,
//!   `GET /api/v1/auth/me`: opaque cookie sessions (see `libris-auth`).
//! - `GET /api/v1/collections`, `GET /api/v1/books`: authz-filtered reads.
//! - `GET /api/v1/books/{uuid}`, `.../files/{file_id}/download`,
//!   `GET /api/v1/books/{uuid}/cover`: per-object reads behind the same
//!   SQL policy as the list views (invisible and nonexistent ids are an
//!   identical 404; downloads are per-file and IDOR-safe; a cover is
//!   served only when its source file is readable by the caller).
//!
//! Authentication on protected routes is either the session cookie or an
//! `Authorization: Bearer libris_...` API token (see
//! [`authenticated_user`]); a presented `Authorization` header always
//! takes precedence over the cookie, and any non-Bearer/malformed value
//! fails closed as 401 (never a silent cookie fallback).
//!
//! Security headers (plan section 8.2) are applied to every response via
//! `SetResponseHeaderLayer`. HSTS is sent when `https_enforced` is on.
//! CORS is deny-by-default: no `CorsLayer` is installed, so cross-origin
//! reads are not allowed (same-origin only).
//! All errors are `application/problem+json` (RFC 9457).
//!
//! Pagination (`GET /api/v1/books`): `limit`/`offset` query parameters
//! (default limit 50, max 200; invalid values are clamped). `total` in the
//! response is the count after authz filtering, never the global total.

use axum::{
    Json, Router,
    body::Body,
    extract::{ConnectInfo, Path, Query, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use libris_api::{ApiError, Health, ProblemDetails};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tower_http::set_header::SetResponseHeaderLayer;
use utoipa::{IntoParams, OpenApi, ToSchema};

const SESSION_COOKIE: &str = "libris_session";
const SESSION_COOKIE_MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;
const MAX_LOGIN_ATTEMPTS: u32 = 5;
const LOGIN_WINDOW: Duration = Duration::from_secs(60);
const LOGIN_MAX_KEYS: usize = 1024;
const DEFAULT_BOOK_LIMIT: i64 = 50;
const MAX_BOOK_LIMIT: i64 = 200;

// ---- login rate limiting (bounded memory) ----

#[derive(Debug, Clone, Copy)]
struct AttemptWindow {
    start: Instant,
    count: u32,
}

#[derive(Debug, Default)]
struct LoginState {
    attempts: HashMap<String, AttemptWindow>,
}

/// Fixed-window login limiter keyed by TCP peer IP and by lower-cased
/// account. The map is bounded (`LOGIN_MAX_KEYS`); expired windows are
/// pruned on every call and the oldest window is evicted when full, so
/// memory cannot grow unboundedly under attack. Only failed verifications
/// are recorded; a success clears the account bucket.
#[derive(Debug)]
struct LoginGuard {
    state: Mutex<LoginState>,
    max_attempts: u32,
    window: Duration,
    max_keys: usize,
}

impl LoginGuard {
    fn new(max_attempts: u32, window: Duration, max_keys: usize) -> Self {
        Self {
            state: Mutex::new(LoginState::default()),
            max_attempts,
            window,
            max_keys,
        }
    }

    fn default_guard() -> Self {
        Self::new(MAX_LOGIN_ATTEMPTS, LOGIN_WINDOW, LOGIN_MAX_KEYS)
    }

    fn prune_locked(state: &mut LoginState, now: Instant, window: Duration) {
        state.attempts.retain(|_, w| w.start + window > now);
    }

    fn evict_if_full_locked(state: &mut LoginState, max_keys: usize) {
        while state.attempts.len() >= max_keys {
            let oldest = state
                .attempts
                .iter()
                .min_by_key(|(_, w)| w.start)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(key) => {
                    state.attempts.remove(&key);
                }
                None => break,
            }
        }
    }

    fn blocked_retry_after(&self, key: &str, now: Instant) -> Option<u64> {
        let state = self.state.lock().expect("login guard lock");
        state
            .attempts
            .get(key)
            .filter(|w| w.count >= self.max_attempts)
            .map(|w| {
                let elapsed = now.duration_since(w.start).as_secs();
                self.window.as_secs().saturating_sub(elapsed).max(1)
            })
    }

    /// `Some(retry_after_secs)` when the login must be refused before the
    /// expensive password check.
    fn check(&self, ip: &str, account: &str) -> Option<u64> {
        let now = Instant::now();
        let mut state = self.state.lock().expect("login guard lock");
        Self::prune_locked(&mut state, now, self.window);
        drop(state);
        self.blocked_retry_after(&format!("ip:{ip}"), now)
            .or_else(|| self.blocked_retry_after(&format!("acct:{account}"), now))
    }

    fn record(&self, key: &str, now: Instant) {
        let mut state = self.state.lock().expect("login guard lock");
        Self::prune_locked(&mut state, now, self.window);
        if let Some(w) = state.attempts.get_mut(key) {
            *w = AttemptWindow {
                start: w.start,
                count: w.count + 1,
            };
        } else {
            Self::evict_if_full_locked(&mut state, self.max_keys);
            state.attempts.insert(
                key.to_string(),
                AttemptWindow {
                    start: now,
                    count: 1,
                },
            );
        }
    }

    fn record_failure(&self, ip: &str, account: &str) {
        let now = Instant::now();
        self.record(&format!("ip:{ip}"), now);
        self.record(&format!("acct:{account}"), now);
    }

    fn record_success(&self, account: &str) {
        let mut state = self.state.lock().expect("login guard lock");
        state.attempts.remove(&format!("acct:{account}"));
    }
}

fn account_key(username: &str) -> String {
    username.to_ascii_lowercase()
}

#[derive(Debug, Clone)]
pub struct AppState {
    pub data_dir: PathBuf,
    db: Option<libris_storage::Db>,
    https_enforced: bool,
    login_guard: Arc<LoginGuard>,
}

impl AppState {
    /// Skeleton state without a database (readiness probes / health only).
    #[allow(dead_code)]
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            db: None,
            https_enforced: true,
            login_guard: Arc::new(LoginGuard::default_guard()),
        }
    }

    pub fn with_db(data_dir: PathBuf, db: libris_storage::Db, https_enforced: bool) -> Self {
        Self {
            data_dir,
            db: Some(db),
            https_enforced,
            login_guard: Arc::new(LoginGuard::default_guard()),
        }
    }
}

// ---- API DTOs ----

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CurrentUser {
    pub username: String,
    pub role: String,
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CollectionDto {
    pub uuid: String,
    pub name: String,
    pub mode: String,
    pub level: String,
    pub book_count: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BookDto {
    pub uuid: String,
    pub title: String,
    pub title_sort: String,
    pub series: Option<String>,
    pub series_index: Option<f64>,
    pub publisher: Option<String>,
    pub pubdate: Option<String>,
    pub language: Option<String>,
    pub source_rating: Option<i64>,
    pub authors: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BookListResponse {
    pub items: Vec<BookDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone, Default, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub struct BookListQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// One readable file of a book (download target). `filename` is the
/// stored file name only (never a server path); the full relative path
/// and collection root are never exposed.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BookFileDto {
    pub id: i64,
    pub filename: String,
    pub format: String,
    pub size: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BookDetailDto {
    pub uuid: String,
    pub title: String,
    pub title_sort: String,
    pub series: Option<String>,
    pub series_index: Option<f64>,
    pub publisher: Option<String>,
    pub pubdate: Option<String>,
    pub language: Option<String>,
    pub source_rating: Option<i64>,
    pub authors: Option<String>,
    /// Only files the caller may read (present + readable collection).
    pub files: Vec<BookFileDto>,
}

#[derive(Debug, Clone, OpenApi)]
#[openapi(
    info(title = "LibrisGratiaLibris API", version = env!("CARGO_PKG_VERSION"), description = "Library API (Phase 3: health + auth sessions + authz-filtered reads + book detail, per-file downloads, covers, bearer tokens)"),
    paths(
        healthz, readyz,
        login, logout, me,
        list_collections, list_books,
        book_detail, download_book_file, book_cover
    ),
    components(schemas(
        Health,
        ProblemDetails,
        LoginRequest,
        CurrentUser,
        CollectionDto,
        BookDto,
        BookListResponse,
        BookFileDto,
        BookDetailDto
    ))
)]
pub struct ApiDoc;

fn problem_response(status: StatusCode, problem: ProblemDetails) -> Response {
    let body = serde_json::to_vec(&problem).unwrap_or_else(|_| b"{}".to_vec());
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    (status, headers, body).into_response()
}

fn problem(status: StatusCode, code: &str, message: &str) -> Response {
    let err = ApiError::new(code, message);
    problem_response(status, err.to_problem_details(status.as_u16()))
}

fn unauthenticated() -> Response {
    problem(
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
        "authentication required",
    )
}

/// The one 404 every invisible-or-nonexistent object answers with:
/// book detail, download, and cover are byte-identical, so probing an
/// id cannot tell "exists but not yours" from "does not exist".
fn not_found_response() -> Response {
    problem(StatusCode::NOT_FOUND, "not_found", "resource not found")
}

/// Authorized, but the bytes are not there (missing on disk / unreadable
/// collection root / corrupt cache entry). 503 (not 404): the database
/// authoritatively says the object is present, so its absence is a
/// server-side inconsistency, never a caller-visible "not found".
fn file_unavailable() -> Response {
    problem(
        StatusCode::SERVICE_UNAVAILABLE,
        "file_unavailable",
        "file is temporarily unavailable",
    )
}

fn db_unavailable() -> Response {
    problem(
        StatusCode::SERVICE_UNAVAILABLE,
        "database_unavailable",
        "database is not ready",
    )
}

fn internal_error() -> Response {
    problem(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "internal error",
    )
}

#[utoipa::path(
    get,
    path = "/healthz",
    tag = "health",
    responses((status = 200, description = "Liveness ok", body = Health))
)]
async fn healthz() -> Json<Health> {
    Json(Health::default())
}

#[utoipa::path(
    get,
    path = "/readyz",
    tag = "health",
    responses(
        (status = 200, description = "Database ready", body = Health),
        (status = 503, description = "Database not ready", body = ProblemDetails)
    )
)]
async fn readyz(State(state): State<AppState>) -> Response {
    let db_path = state.data_dir.join("db.sqlite");
    match libris_storage::Db::open_read_only(&db_path).await {
        Ok(db) => match db.integrity_check().await {
            Ok(check) if check == "ok" => Json(Health::default()).into_response(),
            Ok(other) => {
                tracing::warn!(result = %other, "readiness integrity check not ok");
                problem(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "database_unavailable",
                    "database is not ready",
                )
            }
            Err(e) => {
                tracing::warn!(error = %e, "readiness integrity check failed");
                problem(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "database_unavailable",
                    "database is not ready",
                )
            }
        },
        Err(e) => {
            tracing::warn!(error = %e, "readiness open failed");
            problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "database_unavailable",
                "database is not ready",
            )
        }
    }
}

// ---- session cookie helpers ----

fn session_secret(headers: &HeaderMap) -> Option<String> {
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

fn set_session_cookie(secret: &str, https_enforced: bool) -> HeaderValue {
    let mut v = format!(
        "{SESSION_COOKIE}={secret}; HttpOnly; Path=/; SameSite=Lax; Max-Age={SESSION_COOKIE_MAX_AGE_SECS}"
    );
    if https_enforced {
        v.push_str("; Secure");
    }
    HeaderValue::from_str(&v).expect("cookie value is static-shape")
}

fn clear_session_cookie(https_enforced: bool) -> HeaderValue {
    let mut v = format!(
        "{SESSION_COOKIE}=; HttpOnly; Path=/; SameSite=Lax; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT"
    );
    if https_enforced {
        v.push_str("; Secure");
    }
    HeaderValue::from_str(&v).expect("cookie value is static-shape")
}

fn client_ip(connect: &ConnectInfo<SocketAddr>) -> String {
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
/// `Authorization: Bearer libris_...` (verified by `libris-auth`:
/// prefix+hash at rest, expiry, immediate-revoke, throttled
/// `last_used_at`). Bearer scope may only narrow the owner's rights:
/// a token without the `read` scope is out of scope here and fails as
/// the identical 401, as do invalid/expired/revoked tokens and
/// disabled owners. Collection rights are re-checked in SQL per
/// request, so revoking a grant or disabling a user takes effect on
/// the very next request for tokens exactly as for sessions.
async fn authenticated_user(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<libris_auth::AuthnContext, Response> {
    let presented = match presented_credential(headers) {
        PresentedCredential::None | PresentedCredential::Malformed => {
            return Err(unauthenticated());
        }
        PresentedCredential::Session(secret) => libris_auth::Presented::SessionCookie(secret),
        PresentedCredential::Bearer(token) => libris_auth::Presented::BearerToken(token),
    };
    let is_bearer = matches!(presented, libris_auth::Presented::BearerToken(_));
    let db = state.db.as_ref().ok_or_else(db_unavailable)?;
    let authz = libris_auth::DbAuthz::new(db.clone());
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
        Err(libris_auth::AuthError::InvalidCredentials | libris_auth::AuthError::Disabled) => {
            Err(unauthenticated())
        }
        Err(libris_auth::AuthError::InvalidInput(_)) if is_bearer => Err(unauthenticated()),
        Err(e) => {
            tracing::warn!(error = %e, "authentication failed");
            Err(internal_error())
        }
    }
}

async fn current_user_body(
    state: &AppState,
    ctx: &libris_auth::AuthnContext,
) -> Result<CurrentUser, Response> {
    let db = state.db.as_ref().ok_or_else(db_unavailable)?;
    let row = db.get_user(ctx.user_id).await.map_err(|e| {
        tracing::warn!(error = %e, "current user lookup failed");
        internal_error()
    })?;
    let role = match ctx.role {
        libris_auth::Role::Admin => "admin",
        libris_auth::Role::User => "user",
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
        (status = 400, description = "Invalid request body", body = ProblemDetails),
        (status = 401, description = "Invalid credentials (unknown user and wrong password are identical)", body = ProblemDetails),
        (status = 429, description = "Rate limited (per-IP and per-account)", body = ProblemDetails),
        (status = 503, description = "Database unavailable", body = ProblemDetails)
    )
)]
#[allow(clippy::too_many_arguments)]
async fn login(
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
    let ip = client_ip(&connect);
    let account = account_key(&req.username);
    if let Some(retry_after) = state.login_guard.check(&ip, &account) {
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
    let authz = libris_auth::DbAuthz::new(db.clone());
    let ctx = match authz
        .authenticate(libris_auth::Presented::Basic {
            username: req.username.clone(),
            password: req.password.clone(),
        })
        .await
    {
        Ok(ctx) => ctx,
        // Unknown user, wrong password, and disabled accounts share one
        // generic failure (dummy verify inside `auth` keeps timing similar).
        Err(libris_auth::AuthError::InvalidCredentials | libris_auth::AuthError::Disabled) => {
            state.login_guard.record_failure(&ip, &account);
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
        let _ = libris_auth::delete_session_by_secret(db, &old).await;
    }
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let secret =
        match libris_auth::create_session_for_user(db, ctx.user_id, user_agent.as_deref()).await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(error = %e, "session creation failed");
                return internal_error();
            }
        };
    state.login_guard.record_success(&account);
    let user = match current_user_body(&state, &ctx).await {
        Ok(u) => u,
        Err(resp) => {
            let _ = libris_auth::delete_session_by_secret(db, &secret).await;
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
        (status = 401, description = "Authentication required", body = ProblemDetails)
    )
)]
async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    // Logout is a protected route: any valid credential authenticates it.
    // A session cookie is destroyed server-side; a bearer token has no
    // session to destroy, so logout is a no-op for it and the token
    // stays valid (revocation is owned by `libris token`, CLI).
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
        if let Err(e) = libris_auth::delete_session_by_secret(db, &secret).await {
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
        (status = 401, description = "Authentication required", body = ProblemDetails)
    )
)]
async fn me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    match current_user_body(&state, &ctx).await {
        Ok(user) => Json(user).into_response(),
        Err(resp) => resp,
    }
}

// ---- reads (authz-filtered in SQL) ----

#[utoipa::path(
    get,
    path = "/api/v1/collections",
    tag = "collections",
    description = "Collections visible to the caller. The `libris_session` cookie is required. The server filesystem root is never exposed.",
    responses(
        (status = 200, description = "Visible collections", body = Vec<CollectionDto>),
        (status = 401, description = "Authentication required", body = ProblemDetails)
    )
)]
async fn list_collections(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let is_admin = ctx.is_admin();
    let rows = match db.visible_collections(ctx.user_id, is_admin).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "collections list failed");
            return internal_error();
        }
    };
    let items: Vec<CollectionDto> = rows
        .into_iter()
        .map(|r| CollectionDto {
            uuid: r.uuid,
            name: r.name,
            mode: r.mode,
            level: r.level,
            book_count: r.book_count,
        })
        .collect();
    Json(items).into_response()
}

#[utoipa::path(
    get,
    path = "/api/v1/books",
    tag = "books",
    description = "Books visible to the caller (≥1 present file in a readable collection; checked in SQL). Pagination is limit/offset: `limit` defaults to 50 (max 200), `offset` defaults to 0; out-of-range values are clamped. `total` counts after filtering.",
    params(("limit" = Option<i64>, Query, description = "Page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Page offset (default 0)")),
    responses(
        (status = 200, description = "Visible books with post-filter total", body = BookListResponse),
        (status = 400, description = "Invalid pagination parameters", body = ProblemDetails),
        (status = 401, description = "Authentication required", body = ProblemDetails)
    )
)]
async fn list_books(
    State(state): State<AppState>,
    headers: HeaderMap,
    query: Result<Query<BookListQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let params = match query {
        Ok(q) => q.0,
        Err(e) => {
            tracing::warn!(error = %e, "books pagination rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid pagination parameters",
            );
        }
    };
    let limit = params
        .limit
        .unwrap_or(DEFAULT_BOOK_LIMIT)
        .clamp(1, MAX_BOOK_LIMIT);
    let offset = params.offset.unwrap_or(0).max(0);
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let is_admin = ctx.is_admin();
    let (rows, total) = match db
        .list_visible_books(ctx.user_id, is_admin, limit, offset)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "books list failed");
            return internal_error();
        }
    };
    let items: Vec<BookDto> = rows
        .into_iter()
        .map(|r| BookDto {
            uuid: r.uuid,
            title: r.title,
            title_sort: r.title_sort,
            series: r.series_name,
            series_index: r.series_index,
            publisher: r.publisher_name,
            pubdate: r.pubdate,
            language: r.language,
            source_rating: r.source_rating,
            authors: r.authors,
        })
        .collect();
    Json(BookListResponse {
        items,
        total,
        limit,
        offset,
    })
    .into_response()
}

fn book_dto(r: libris_storage::VisibleBookRow) -> BookDto {
    BookDto {
        uuid: r.uuid,
        title: r.title,
        title_sort: r.title_sort,
        series: r.series_name,
        series_index: r.series_index,
        publisher: r.publisher_name,
        pubdate: r.pubdate,
        language: r.language,
        source_rating: r.source_rating,
        authors: r.authors,
    }
}

/// File name component of a stored relative path (the path itself is
/// never exposed or used as a filesystem path by the server: I/O goes
/// through `SecureCollectionFs` with the stored raw/norm pair).
fn file_basename(rel_path_raw: &str) -> &str {
    rel_path_raw.rsplit('/').next().unwrap_or(rel_path_raw)
}

#[utoipa::path(
    get,
    path = "/api/v1/books/{uuid}",
    tag = "books",
    description = "One book visible to the caller (same rule as the list: ≥1 present file in a readable collection; hidden excluded). Invisible and nonexistent uuids are an identical 404. `files` lists only files the caller may read.",
    params(("uuid" = String, Path, description = "Book uuid")),
    responses(
        (status = 200, description = "Visible book with its readable files", body = BookDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails),
        (status = 404, description = "Book not found or not visible (identical either way)", body = ProblemDetails)
    )
)]
async fn book_detail(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let is_admin = ctx.is_admin();
    let row = match db.visible_book_detail(ctx.user_id, is_admin, &uuid).await {
        Ok(Some(row)) => row,
        Ok(None) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "book detail failed");
            return internal_error();
        }
    };
    let files = match db.visible_book_files(ctx.user_id, is_admin, row.id).await {
        Ok(files) => files,
        Err(e) => {
            tracing::warn!(error = %e, "book detail files failed");
            return internal_error();
        }
    };
    let base = book_dto(row);
    Json(BookDetailDto {
        uuid: base.uuid,
        title: base.title,
        title_sort: base.title_sort,
        series: base.series,
        series_index: base.series_index,
        publisher: base.publisher,
        pubdate: base.pubdate,
        language: base.language,
        source_rating: base.source_rating,
        authors: base.authors,
        files: files
            .into_iter()
            .map(|f| BookFileDto {
                id: f.id,
                filename: file_basename(&f.rel_path_raw).to_string(),
                format: f.format,
                size: f.size,
            })
            .collect(),
    })
    .into_response()
}

/// MIME sniffed from the file's own bytes via `libris-formats` handler
/// probes (never the extension, never stored metadata). Unknown content
/// is served as `application/octet-stream` (with `nosniff` + attachment
/// the client cannot be tricked into rendering it as anything else).
fn sniff_download_mime(head: &[u8]) -> &'static str {
    use libris_formats::FormatHandler as _;
    let limits = libris_formats::ParseLimits::default();
    if libris_formats::epub::EpubHandler::new(limits.clone()).probe(head) {
        "application/epub+zip"
    } else if libris_formats::mobi::MobiHandler::new(limits).probe(head) {
        "application/x-mobipocket-ebook"
    } else {
        "application/octet-stream"
    }
}

/// Server-derived `Content-Disposition` file name: ASCII-safe rendering
/// of the stored file name (alphanumerics plus `.`, `-`, `_`; anything
/// else becomes `_`), so no raw path, quote, or control byte can reach
/// the header. Falls back to `download` when nothing survives.
fn download_filename(rel_path_raw: &str) -> String {
    let sanitized: String = file_basename(rel_path_raw)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let name = sanitized.trim_matches(|c| c == '.' || c == '_' || c == '-');
    let name = if name.is_empty() { "download" } else { name };
    name.chars().take(100).collect()
}

/// Chunk stream over the single fd opened for a download. A producer
/// thread reads the fd (never the path again), so bytes come from the
/// opened snapshot: a later rename/replace/truncate of the path cannot
/// change what is served (plan section 11). Reading stops at the length
/// the fd reported when it was opened.
#[derive(Debug)]
struct FdChunkStream {
    rx: tokio::sync::mpsc::Receiver<Result<Vec<u8>, std::io::Error>>,
}

impl FdChunkStream {
    fn spawn(mut file: libris_collfs::OpenedFile, total: u64) -> Self {
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        std::thread::spawn(move || {
            use std::io::Read as _;
            let mut remaining = total;
            let mut buf = vec![0u8; 65536];
            while remaining > 0 {
                let want = remaining.min(buf.len() as u64) as usize;
                match file.read(&mut buf[..want]) {
                    Ok(0) => break,
                    Ok(n) => {
                        remaining -= n as u64;
                        if tx.blocking_send(Ok(buf[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.blocking_send(Err(e));
                        break;
                    }
                }
            }
        });
        Self { rx }
    }
}

impl futures_core::Stream for FdChunkStream {
    type Item = Result<Vec<u8>, std::io::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/books/{uuid}/files/{file_id}/download",
    tag = "books",
    description = "Download one exact `book_files` row. The file must belong to the book AND sit in a collection the caller can read, else the identical 404 as book detail (IDOR-safe). MIME is sniffed from content, the file name is server-derived, and bytes stream from the single opened fd. A file that is authorized but missing on disk is 503 `file_unavailable`.",
    params(("uuid" = String, Path, description = "Book uuid"), ("file_id" = i64, Path, description = "book_files row id")),
    responses(
        (status = 200, description = "File bytes (sniffed content type, attachment)", body = Vec<u8>),
        (status = 401, description = "Authentication required", body = ProblemDetails),
        (status = 404, description = "Book/file not found or not readable (identical either way)", body = ProblemDetails),
        (status = 503, description = "File authorized but unavailable on disk", body = ProblemDetails)
    )
)]
async fn download_book_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((uuid, file_id_raw)): Path<(String, String)>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    // A non-numeric file_id is simply a nonexistent file: identical 404.
    let Ok(file_id) = file_id_raw.parse::<i64>() else {
        return not_found_response();
    };
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let row = match db
        .visible_book_file(ctx.user_id, ctx.is_admin(), &uuid, file_id)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "download lookup failed");
            return internal_error();
        }
    };
    // One open, descriptor-relative to the collection root. Everything
    // below reads this fd; the path is never re-resolved.
    let fs = match libris_collfs::open_collection(
        std::path::Path::new(&row.root_path),
        row.follow_symlinks,
    ) {
        Ok(fs) => fs,
        Err(e) => {
            tracing::warn!(error = %e, book_id = row.book_id, "collection root unavailable");
            return file_unavailable();
        }
    };
    let mut opened = match fs.open_read(&libris_collfs::RelativePath {
        raw: row.rel_path_raw.clone(),
        norm: row.rel_path_norm.clone(),
    }) {
        Ok(opened) => opened,
        Err(e) => {
            tracing::warn!(error = %e, book_id = row.book_id, "download open failed");
            return file_unavailable();
        }
    };
    // Sniff the head from the same fd, then rewind it for the stream.
    let total = opened.len();
    let mut head = vec![0u8; total.min(4096) as usize];
    {
        use std::io::Read as _;
        let mut filled = 0;
        while filled < head.len() {
            match opened.read(&mut head[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) => {
                    tracing::warn!(error = %e, "download sniff failed");
                    return file_unavailable();
                }
            }
        }
        head.truncate(filled);
        use std::io::{Seek as _, SeekFrom};
        if let Err(e) = opened.seek(SeekFrom::Start(0)) {
            tracing::warn!(error = %e, "download rewind failed");
            return file_unavailable();
        }
    }
    let mime = sniff_download_mime(&head);
    let disposition = format!(
        "attachment; filename=\"{}\"",
        download_filename(&row.rel_path_raw)
    );
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition).expect("filename is ASCII-sanitized"),
    );
    headers.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&total.to_string()).expect("content-length is numeric"),
    );
    (
        StatusCode::OK,
        headers,
        Body::from_stream(FdChunkStream::spawn(opened, total)),
    )
        .into_response()
}

/// Content-addressed cover cache names produced by the scanner:
/// `{64 lowercase hex}.png`. Anything else in the assets table is not
/// a cache name and is never joined onto a path.
fn is_cover_cache_name(name: &str) -> bool {
    name.len() == 68
        && name.ends_with(".png")
        && name[..64]
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

#[utoipa::path(
    get,
    path = "/api/v1/books/{uuid}/cover",
    tag = "books",
    description = "Cover image for a visible book, served from the content-addressed cache (`<data_dir>/cache`). Served only when the cover's source file is readable by the caller; otherwise (and for invisible/nonexistent books) the identical 404 as book detail. A readable cover whose cache file is missing is 503 `file_unavailable`.",
    params(("uuid" = String, Path, description = "Book uuid")),
    responses(
        (status = 200, description = "Cover PNG bytes", body = Vec<u8>),
        (status = 401, description = "Authentication required", body = ProblemDetails),
        (status = 404, description = "Book/cover not found or cover source not readable (identical either way)", body = ProblemDetails),
        (status = 503, description = "Cover authorized but cache file unavailable", body = ProblemDetails)
    )
)]
async fn book_cover(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let row = match db
        .visible_book_cover(ctx.user_id, ctx.is_admin(), &uuid)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "cover lookup failed");
            return internal_error();
        }
    };
    if !is_cover_cache_name(&row.asset_path) {
        tracing::warn!(book_id = row.book_id, "cover asset is not a cache name");
        return not_found_response();
    }
    // Read-only: the cache path is built from the validated file name
    // under `<data_dir>/cache`; nothing is ever written here.
    let cache_path = state.data_dir.join("cache").join(&row.asset_path);
    let bytes = match tokio::fs::read(&cache_path).await {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::warn!(error = %e, book_id = row.book_id, "cover cache read failed");
            return file_unavailable();
        }
    };
    // Covers are stored re-encoded as PNG; refuse anything else rather
    // than serving tampered cache bytes under an image content type.
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        tracing::warn!(book_id = row.book_id, "cover cache entry is not PNG");
        return file_unavailable();
    }
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    (StatusCode::OK, headers, bytes).into_response()
}

async fn openapi_json() -> Response {
    let json = ApiDoc::openapi()
        .to_json()
        .unwrap_or_else(|_| "{}".to_string());
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    (StatusCode::OK, headers, json).into_response()
}

async fn not_found() -> Response {
    not_found_response()
}

async fn method_not_allowed() -> Response {
    problem(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "method not allowed",
    )
}

pub fn build_router(state: AppState) -> Router {
    let https_enforced = state.https_enforced;
    let mut router = Router::new()
        .route("/healthz", get(healthz).fallback(method_not_allowed))
        .route("/readyz", get(readyz).fallback(method_not_allowed))
        .route(
            "/openapi.json",
            get(openapi_json).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/auth/login",
            post(login).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/auth/logout",
            post(logout).fallback(method_not_allowed),
        )
        .route("/api/v1/auth/me", get(me).fallback(method_not_allowed))
        .route(
            "/api/v1/collections",
            get(list_collections).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/books",
            get(list_books).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/books/{uuid}",
            get(book_detail).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/books/{uuid}/files/{file_id}/download",
            get(download_book_file).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/books/{uuid}/cover",
            get(book_cover).fallback(method_not_allowed),
        )
        .fallback(not_found)
        .with_state(state)
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("referrer-policy"),
            HeaderValue::from_static("no-referrer"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'self'; frame-ancestors 'none'"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("x-frame-options"),
            HeaderValue::from_static("DENY"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        ));
    if https_enforced {
        router = router.layer(SetResponseHeaderLayer::overriding(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        ));
    }
    router
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use axum::extract::connect_info::MockConnectInfo;
    use libris_core::CollectionMode;
    use std::net::SocketAddr;
    use tower::ServiceExt;

    async fn get(app: Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        let res = app
            .oneshot(
                axum::http::Request::builder()
                    .uri(uri)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let body = to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        (status, headers, body)
    }

    async fn get_with_cookie(
        app: Router,
        uri: &str,
        cookie: Option<&str>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut b = axum::http::Request::builder().uri(uri);
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        let res = app
            .oneshot(b.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let body = to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        (status, headers, body)
    }

    async fn get_with_auth(
        app: Router,
        uri: &str,
        cookie: Option<&str>,
        bearer: Option<&str>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut b = axum::http::Request::builder().uri(uri);
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        if let Some(t) = bearer {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let res = app
            .oneshot(b.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let body = to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        (status, headers, body)
    }

    async fn post_json(
        app: Router,
        uri: &str,
        cookie: Option<&str>,
        json: &str,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut b = axum::http::Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        let res = app
            .oneshot(b.body(axum::body::Body::from(json.to_string())).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let body = to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        (status, headers, body)
    }

    async fn get_with_origin(app: Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        let res = app
            .oneshot(
                axum::http::Request::builder()
                    .uri(uri)
                    .header("Origin", "https://evil.example.com")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let body = to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        (status, headers, body)
    }

    fn assert_security_headers(headers: &HeaderMap) {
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

    fn temp_app() -> (tempfile::TempDir, Router) {
        let dir = tempfile::tempdir().unwrap();
        let app = build_router(AppState::new(dir.path().to_path_buf()));
        let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
        (dir, app)
    }

    async fn db_app(https_enforced: bool) -> (tempfile::TempDir, libris_storage::Db, Router) {
        let dir = tempfile::tempdir().unwrap();
        let db = libris_storage::Db::open(&dir.path().join("db.sqlite"))
            .await
            .unwrap();
        let state = AppState::with_db(dir.path().to_path_buf(), db.clone(), https_enforced);
        let app = build_router(state);
        let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
        (dir, db, app)
    }

    async fn seed_user(
        db: &libris_storage::Db,
        username: &str,
        password: &str,
        role: &str,
    ) -> libris_storage::UserRow {
        let hash = libris_auth::hash_password(password).unwrap();
        db.create_user(username, None, &hash, role).await.unwrap()
    }

    fn cookie_from(headers: &HeaderMap) -> String {
        let set_cookie = headers
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .unwrap()
            .to_string();
        let pair = set_cookie.split(';').next().unwrap();
        pair.to_string()
    }

    async fn login_ok(app: Router, username: &str, password: &str) -> (HeaderMap, Vec<u8>) {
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

    #[tokio::test]
    async fn healthz_200_and_shape() {
        let (_dir, app) = temp_app();
        let (status, headers, body) = get(app, "/healthz").await;
        assert_eq!(status, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["status"], "ok");
        assert!(v["version"].as_str().is_some_and(|s| !s.is_empty()));
        assert_security_headers(&headers);
    }

    #[tokio::test]
    async fn readyz_200_on_good_data_dir() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("db.sqlite");
        let db = libris_storage::Db::open(&db_path).await.unwrap();
        db.checkpoint().await.unwrap();
        drop(db);

        let app = build_router(AppState::new(dir.path().to_path_buf()));
        let (status, headers, body) = get(app, "/readyz").await;
        assert_eq!(status, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["status"], "ok");
        assert_security_headers(&headers);
    }

    #[tokio::test]
    async fn readyz_503_on_invalid_data_dir() {
        // data_dir is a regular file, not a directory.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-dir");
        std::fs::write(&file, b"garbage").unwrap();
        let app = build_router(AppState::new(file.clone()));
        let (status, headers, body) = get(app, "/readyz").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            headers.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["type"], "about:blank");
        assert_eq!(v["status"], 503);
        assert!(v["title"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(v["detail"].as_str().is_some_and(|s| !s.is_empty()));
        assert_security_headers(&headers);
    }

    #[tokio::test]
    async fn readyz_503_on_missing_db() {
        // Empty dir: no db.sqlite -> read-only open must fail closed.
        let (_dir, app) = temp_app();
        let (status, _headers, body) = get(app, "/readyz").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["status"], 503);
    }

    #[tokio::test]
    async fn security_headers_on_all_surfaces() {
        let (_dir, app) = temp_app();
        let (_, headers, _) = get(app.clone(), "/healthz").await;
        assert_security_headers(&headers);
        let (_, headers, _) = get(app.clone(), "/openapi.json").await;
        assert_security_headers(&headers);
        let (_, headers, _) = get(app.clone(), "/readyz").await;
        assert_security_headers(&headers);
        let (_, headers, _) = get(app, "/missing").await;
        assert_security_headers(&headers);
    }

    #[tokio::test]
    async fn hsts_only_when_https_enforced() {
        let dir = tempfile::tempdir().unwrap();
        let db = libris_storage::Db::open(&dir.path().join("db.sqlite"))
            .await
            .unwrap();
        let app = build_router(AppState::with_db(
            dir.path().to_path_buf(),
            db.clone(),
            true,
        ));
        let (_, headers, _) = get(app, "/healthz").await;
        assert_eq!(
            headers
                .get("strict-transport-security")
                .and_then(|v| v.to_str().ok()),
            Some("max-age=31536000; includeSubDomains")
        );
        let dir2 = tempfile::tempdir().unwrap();
        let db2 = libris_storage::Db::open(&dir2.path().join("db.sqlite"))
            .await
            .unwrap();
        let app2 = build_router(AppState::with_db(dir2.path().to_path_buf(), db2, false));
        let (_, headers2, _) = get(app2, "/healthz").await;
        assert!(headers2.get("strict-transport-security").is_none());
    }

    #[tokio::test]
    async fn openapi_json_contains_all_paths() {
        let (_dir, app) = temp_app();
        let (status, headers, body) = get(app, "/openapi.json").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(v.get("openapi").is_some(), "openapi field present");
        for (path, method) in [
            ("/healthz", "get"),
            ("/readyz", "get"),
            ("/api/v1/auth/login", "post"),
            ("/api/v1/auth/logout", "post"),
            ("/api/v1/auth/me", "get"),
            ("/api/v1/collections", "get"),
            ("/api/v1/books", "get"),
            ("/api/v1/books/{uuid}", "get"),
            ("/api/v1/books/{uuid}/files/{file_id}/download", "get"),
            ("/api/v1/books/{uuid}/cover", "get"),
        ] {
            assert!(
                v["paths"][path][method].is_object(),
                "{method} {path} in spec"
            );
        }
    }

    #[tokio::test]
    async fn not_found_is_problem_json() {
        let (_dir, app) = temp_app();
        let (status, headers, body) = get(app, "/nope").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            headers.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["status"], 404);
        assert_security_headers(&headers);
    }

    #[tokio::test]
    async fn cors_deny_by_default() {
        let (_dir, app) = temp_app();
        let (_, headers, _) = get_with_origin(app.clone(), "/healthz").await;
        assert!(
            headers.get("access-control-allow-origin").is_none(),
            "no CORS allow-origin header (same-origin only)"
        );
        let (_, headers, _) = get_with_origin(app, "/openapi.json").await;
        assert!(headers.get("access-control-allow-origin").is_none());
    }

    #[tokio::test]
    async fn login_ok_cookie_flags_and_me_roundtrip() {
        let (_dir, db, app) = db_app(true).await;
        seed_user(&db, "alice", "correct-horse-123", "user").await;
        let (headers, body) = login_ok(app.clone(), "alice", "correct-horse-123").await;
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["username"], "alice");
        assert_eq!(v["role"], "user");
        assert!(v.get("display_name").is_some());
        let set_cookie = headers
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .unwrap();
        assert!(
            set_cookie.starts_with("libris_session="),
            "cookie name: {set_cookie}"
        );
        assert!(set_cookie.contains("HttpOnly"), "HttpOnly: {set_cookie}");
        assert!(
            set_cookie.contains("SameSite=Lax"),
            "SameSite: {set_cookie}"
        );
        assert!(set_cookie.contains("Path=/"), "Path: {set_cookie}");
        assert!(
            set_cookie.contains("Secure"),
            "Secure (https enforced): {set_cookie}"
        );
        assert!(
            set_cookie.contains("Max-Age=2592000"),
            "Max-Age: {set_cookie}"
        );
        assert!(
            set_cookie.contains("; "),
            "cookie has separators: {set_cookie}"
        );
        assert_security_headers(&headers);
        let cookie = cookie_from(&headers);
        let (status, _, me_body) = get_with_cookie(app, "/api/v1/auth/me", Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK);
        let me: serde_json::Value = serde_json::from_slice(&me_body).unwrap();
        assert_eq!(me["username"], "alice");
    }

    #[tokio::test]
    async fn login_cookie_secure_only_when_https_enforced() {
        let (_dir, db, app) = db_app(false).await;
        seed_user(&db, "alice", "correct-horse-123", "user").await;
        let (headers, _) = login_ok(app, "alice", "correct-horse-123").await;
        let set_cookie = headers
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .unwrap();
        assert!(
            !set_cookie.contains("Secure"),
            "no Secure over HTTP: {set_cookie}"
        );
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("SameSite=Lax"));
    }

    #[tokio::test]
    async fn login_failures_identical_for_wrong_password_and_unknown_user() {
        let (_dir, db, app) = db_app(true).await;
        seed_user(&db, "alice", "correct-horse-123", "user").await;
        let wrong =
            serde_json::json!({"username": "alice", "password": "wrong-horse-123"}).to_string();
        let (s1, h1, b1) = post_json(app.clone(), "/api/v1/auth/login", None, &wrong).await;
        let ghost =
            serde_json::json!({"username": "ghost", "password": "correct-horse-123"}).to_string();
        let (s2, h2, b2) = post_json(app, "/api/v1/auth/login", None, &ghost).await;
        assert_eq!(s1, StatusCode::UNAUTHORIZED);
        assert_eq!(s2, StatusCode::UNAUTHORIZED);
        assert_eq!(b1, b2, "bodies must be byte-identical (no enumeration)");
        let v1: serde_json::Value = serde_json::from_slice(&b1).unwrap();
        let v2: serde_json::Value = serde_json::from_slice(&b2).unwrap();
        assert_eq!(v1, v2);
        assert_eq!(v1["title"], "invalid_credentials");
        assert_eq!(v1["status"], 401);
        assert_eq!(
            h1.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        assert_eq!(
            h2.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        assert!(h1.get(header::SET_COOKIE).is_none());
        assert!(h2.get(header::SET_COOKIE).is_none());
    }

    #[tokio::test]
    async fn login_rate_limit_trips_after_n_failures() {
        let (_dir, db, app) = db_app(true).await;
        seed_user(&db, "alice", "correct-horse-123", "user").await;
        let wrong =
            serde_json::json!({"username": "alice", "password": "wrong-horse-123"}).to_string();
        for i in 0..5 {
            let (s, _, _) = post_json(app.clone(), "/api/v1/auth/login", None, &wrong).await;
            assert_eq!(
                s,
                StatusCode::UNAUTHORIZED,
                "failure {i} is 401 before the limit"
            );
        }
        let (s, h, b) = post_json(app, "/api/v1/auth/login", None, &wrong).await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "6th failure is 429");
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "rate_limited");
        assert_eq!(v["status"], 429);
        assert!(h.get(header::RETRY_AFTER).is_some(), "Retry-After present");
        assert!(h.get(header::SET_COOKIE).is_none());
    }

    #[tokio::test]
    async fn logout_kills_session() {
        let (_dir, db, app) = db_app(true).await;
        seed_user(&db, "alice", "correct-horse-123", "user").await;
        let (headers, _) = login_ok(app.clone(), "alice", "correct-horse-123").await;
        let cookie = cookie_from(&headers);
        let (s, _, _) = get_with_cookie(app.clone(), "/api/v1/auth/me", Some(&cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let (s, headers, _) =
            post_json(app.clone(), "/api/v1/auth/logout", Some(&cookie), "").await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let cleared = headers
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .unwrap();
        assert!(cleared.contains("Max-Age=0"), "cleared cookie: {cleared}");
        let (s, _, b) = get_with_cookie(app.clone(), "/api/v1/auth/me", Some(&cookie)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "unauthenticated");
        let (s, _, _) = get_with_cookie(app.clone(), "/api/v1/collections", Some(&cookie)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        // Second logout with the dead cookie is also 401 (logout is protected).
        let (s, _, _) = post_json(app, "/api/v1/auth/logout", Some(&cookie), "").await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn me_401_without_cookie_and_invalid_cookie() {
        let (_dir, db, app) = db_app(true).await;
        seed_user(&db, "alice", "correct-horse-123", "user").await;
        for uri in ["/api/v1/auth/me", "/api/v1/collections", "/api/v1/books"] {
            let (s, h, b) = get_with_cookie(app.clone(), uri, None).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED, "{uri} without cookie");
            let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
            assert_eq!(v["status"], 401);
            assert_eq!(v["title"], "unauthenticated");
            assert_eq!(
                h.get("content-type").and_then(|v| v.to_str().ok()),
                Some("application/problem+json")
            );
            let (s2, _, _) =
                get_with_cookie(app.clone(), uri, Some("libris_session=deadbeefdeadbeef")).await;
            assert_eq!(s2, StatusCode::UNAUTHORIZED, "{uri} with bad cookie");
        }
        // Logout without a cookie is 401 as well.
        let (s, _, _) = post_json(app, "/api/v1/auth/logout", None, "").await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn expired_session_is_401() {
        let (_dir, db, app) = db_app(true).await;
        let user = seed_user(&db, "alice", "correct-horse-123", "user").await;
        let secret = libris_auth::mint_session_secret();
        db.create_session(
            &libris_auth::hash_session_secret(&secret),
            &libris_auth::session_prefix(&secret),
            user.id,
            "2000-01-01",
            "2099-01-01",
            None,
        )
        .await
        .unwrap();
        let cookie = format!("libris_session={secret}");
        let (s, _, _) = get_with_cookie(app, "/api/v1/auth/me", Some(&cookie)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn login_rotates_session() {
        let (_dir, db, app) = db_app(true).await;
        seed_user(&db, "alice", "correct-horse-123", "user").await;
        let (h1, _) = login_ok(app.clone(), "alice", "correct-horse-123").await;
        let c1 = cookie_from(&h1);
        let body =
            serde_json::json!({"username": "alice", "password": "correct-horse-123"}).to_string();
        let (s, h2, _) = post_json(app.clone(), "/api/v1/auth/login", Some(&c1), &body).await;
        assert_eq!(s, StatusCode::OK);
        let c2 = cookie_from(&h2);
        assert_ne!(c1, c2, "login rotates the session secret");
        let (s, _, _) = get_with_cookie(app.clone(), "/api/v1/auth/me", Some(&c1)).await;
        assert_eq!(
            s,
            StatusCode::UNAUTHORIZED,
            "old session destroyed on rotation"
        );
        let (s, _, _) = get_with_cookie(app, "/api/v1/auth/me", Some(&c2)).await;
        assert_eq!(s, StatusCode::OK);
    }

    async fn library_fixture() -> (tempfile::TempDir, libris_storage::Db, Router) {
        let (dir, db, app) = db_app(true).await;
        let alice = seed_user(&db, "alice", "alice-password-123", "user").await;
        let bob = seed_user(&db, "bob", "bob-password-123", "user").await;
        let admin = seed_user(&db, "admin", "admin-password-123", "admin").await;
        let alice_coll = db
            .create_collection(
                "alice-priv",
                "/lib/alice",
                CollectionMode::Readonly,
                false,
                None,
            )
            .await
            .unwrap();
        let bob_coll = db
            .create_collection(
                "bob-priv",
                "/lib/bob",
                CollectionMode::Readonly,
                false,
                None,
            )
            .await
            .unwrap();
        db.grant_access(alice_coll.id, alice.id, "read", Some("test"))
            .await
            .unwrap();
        db.grant_access(bob_coll.id, bob.id, "read", Some("test"))
            .await
            .unwrap();
        let alice_book = db
            .insert_book("Alice Only", "alice only", None, None, None, None, None)
            .await
            .unwrap();
        db.insert_file(
            alice_book.id,
            alice_coll.id,
            "a.epub",
            "a.epub",
            "epub",
            1,
            1,
            "fp-a",
            None,
        )
        .await
        .unwrap();
        let bob_book = db
            .insert_book("Bob Only", "bob only", None, None, None, None, None)
            .await
            .unwrap();
        db.insert_file(
            bob_book.id,
            bob_coll.id,
            "b.epub",
            "b.epub",
            "epub",
            1,
            1,
            "fp-b",
            None,
        )
        .await
        .unwrap();
        // One book with a file in each private collection: visible to both,
        // each only via their own file.
        let both_book = db
            .insert_book("Both Worlds", "both worlds", None, None, None, None, None)
            .await
            .unwrap();
        db.insert_file(
            both_book.id,
            alice_coll.id,
            "both-a.epub",
            "both-a.epub",
            "epub",
            1,
            1,
            "fp-ba",
            None,
        )
        .await
        .unwrap();
        db.insert_file(
            both_book.id,
            bob_coll.id,
            "both-b.epub",
            "both-b.epub",
            "epub",
            1,
            1,
            "fp-bb",
            None,
        )
        .await
        .unwrap();
        let _ = admin;
        (dir, db, app)
    }

    #[tokio::test]
    async fn collections_and_books_filtered_per_user() {
        let (_dir, _db, app) = library_fixture().await;
        let (ah, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
        let alice_cookie = cookie_from(&ah);
        let (bh, _) = login_ok(app.clone(), "bob", "bob-password-123").await;
        let bob_cookie = cookie_from(&bh);

        let (s, _, body) =
            get_with_cookie(app.clone(), "/api/v1/collections", Some(&alice_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let names: Vec<&str> = cols
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["alice-priv"],
            "alice sees only her collection: {cols}"
        );
        let alice_coll = cols.as_array().unwrap()[0].clone();
        assert_eq!(alice_coll["level"], "read");
        assert_eq!(
            alice_coll["book_count"], 2,
            "alice-only + both-worlds: {cols}"
        );
        assert!(
            alice_coll.get("root_path").is_none(),
            "root_path never exposed"
        );

        let (s, _, body) =
            get_with_cookie(app.clone(), "/api/v1/collections", Some(&bob_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let names: Vec<&str> = cols
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["bob-priv"],
            "bob must not see alice-priv: {cols}"
        );

        let (s, _, body) = get_with_cookie(app.clone(), "/api/v1/books", Some(&alice_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let books: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let titles: Vec<&str> = books["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["title"].as_str().unwrap())
            .collect();
        assert_eq!(
            titles,
            vec!["Alice Only", "Both Worlds"],
            "alice books: {books}"
        );
        assert_eq!(books["total"], 2, "post-filter total: {books}");

        let (s, _, body) = get_with_cookie(app.clone(), "/api/v1/books", Some(&bob_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let books: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let titles: Vec<&str> = books["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["title"].as_str().unwrap())
            .collect();
        assert_eq!(
            titles,
            vec!["Bob Only", "Both Worlds"],
            "bob books: {books}"
        );
        assert_eq!(books["total"], 2);
        // Global total would be 3; per-user totals are post-filter.
        assert_ne!(books["total"], 3);

        // Admin sees everything.
        let (admin_h, _) = login_ok(app.clone(), "admin", "admin-password-123").await;
        let admin_cookie = cookie_from(&admin_h);
        let (s, _, body) =
            get_with_cookie(app.clone(), "/api/v1/collections", Some(&admin_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(cols.as_array().unwrap().len(), 2, "admin sees all: {cols}");
        let (s, _, body) = get_with_cookie(app, "/api/v1/books", Some(&admin_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let books: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(books["total"], 3, "admin total: {books}");
        assert_eq!(books["items"].as_array().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn books_pagination_limit_offset() {
        let (dir, db, app) = db_app(true).await;
        let user = seed_user(&db, "alice", "alice-password-123", "user").await;
        let coll = db
            .create_collection(
                "alice-priv",
                "/lib/alice",
                CollectionMode::Readonly,
                false,
                None,
            )
            .await
            .unwrap();
        db.grant_access(coll.id, user.id, "read", Some("test"))
            .await
            .unwrap();
        for title in ["Alpha", "Beta", "Gamma"] {
            let book = db
                .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
                .await
                .unwrap();
            let raw = format!("{title}.epub");
            db.insert_file(
                book.id,
                coll.id,
                &raw,
                &raw,
                "epub",
                1,
                1,
                &format!("fp-{title}"),
                None,
            )
            .await
            .unwrap();
        }
        let _ = dir;
        let (h, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
        let cookie = cookie_from(&h);
        let (s, _, body) =
            get_with_cookie(app.clone(), "/api/v1/books?limit=2&offset=0", Some(&cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let page: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(page["total"], 3);
        assert_eq!(page["limit"], 2);
        assert_eq!(page["offset"], 0);
        assert_eq!(page["items"].as_array().unwrap().len(), 2);
        let (s, _, body) =
            get_with_cookie(app.clone(), "/api/v1/books?limit=2&offset=2", Some(&cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let page: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(page["total"], 3);
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        // Out-of-range values are clamped, never 400/500.
        let (s, _, body) =
            get_with_cookie(app, "/api/v1/books?limit=9999&offset=-5", Some(&cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let page: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(page["limit"], 200);
        assert_eq!(page["offset"], 0);
        assert_eq!(page["items"].as_array().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn login_invalid_json_is_problem_json() {
        let (_dir, db, app) = db_app(true).await;
        seed_user(&db, "alice", "correct-horse-123", "user").await;
        let (s, h, b) = post_json(app, "/api/v1/auth/login", None, "not-json").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["status"], 400);
    }

    // ---- book detail / download / cover / bearer tokens ----

    fn epub_bytes() -> Vec<u8> {
        // ZIP local-file magic is all the EPUB probe needs; the download
        // endpoint serves bytes and sniffs the head, it does not parse.
        let mut v = vec![0x50, 0x4B, 0x03, 0x04];
        v.extend_from_slice(b"epub-bytes-here");
        v.resize(2048, 0xAB);
        v
    }

    fn mobi_bytes() -> Vec<u8> {
        let mut v = vec![0u8; 512];
        v[60..64].copy_from_slice(b"BOOK");
        v[64..68].copy_from_slice(b"MOBI");
        v[100..112].copy_from_slice(b"mobi-bytes!!");
        v
    }

    fn png_bytes() -> Vec<u8> {
        let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
        v.extend_from_slice(b"fake-png-cover-data");
        v
    }

    struct FileFixture {
        _dir: tempfile::TempDir,
        db: libris_storage::Db,
        app: Router,
        alice_cookie: String,
        bob_cookie: String,
        alice_book_uuid: String,
        alice_file_id: i64,
        bob_book_uuid: String,
        bob_file_id: i64,
        both_book_uuid: String,
        both_alice_file_id: i64,
        both_bob_file_id: i64,
        lying_book_uuid: String,
        lying_file_id: i64,
        epub_lying_book_uuid: String,
        epub_lying_file_id: i64,
        ghost_book_uuid: String,
        ghost_file_id: i64,
        nocache_book_uuid: String,
    }

    async fn file_fixture() -> FileFixture {
        let (dir, db, app) = db_app(true).await;
        let alice = seed_user(&db, "alice", "alice-password-123", "user").await;
        let bob = seed_user(&db, "bob", "bob-password-123", "user").await;
        let alice_root = dir.path().join("lib-alice");
        let bob_root = dir.path().join("lib-bob");
        std::fs::create_dir_all(alice_root.join("sub")).unwrap();
        std::fs::create_dir_all(bob_root.join("sub")).unwrap();
        let alice_coll = db
            .create_collection(
                "alice-priv",
                alice_root.to_str().unwrap(),
                CollectionMode::Readonly,
                false,
                None,
            )
            .await
            .unwrap();
        let bob_coll = db
            .create_collection(
                "bob-priv",
                bob_root.to_str().unwrap(),
                CollectionMode::Readonly,
                false,
                None,
            )
            .await
            .unwrap();
        db.grant_access(alice_coll.id, alice.id, "read", Some("test"))
            .await
            .unwrap();
        db.grant_access(bob_coll.id, bob.id, "read", Some("test"))
            .await
            .unwrap();

        #[allow(clippy::too_many_arguments)]
        async fn add_book(
            db: &libris_storage::Db,
            title: &str,
            coll_id: i64,
            rel: &str,
            format: &str,
            bytes: &[u8],
            root: &std::path::Path,
            write_disk: bool,
        ) -> (libris_storage::BookRow, libris_storage::BookFileRow) {
            let book = db
                .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
                .await
                .unwrap();
            let file = db
                .insert_file(
                    book.id,
                    coll_id,
                    rel,
                    rel,
                    format,
                    bytes.len() as i64,
                    1,
                    &format!("fp-{title}"),
                    None,
                )
                .await
                .unwrap();
            if write_disk {
                let path = root.join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, bytes).unwrap();
            }
            (book, file)
        }

        let epub = epub_bytes();
        let mobi = mobi_bytes();
        let (alice_book, alice_file) = add_book(
            &db,
            "Alice Only",
            alice_coll.id,
            "alice.epub",
            "epub",
            &epub,
            &alice_root,
            true,
        )
        .await;
        let (bob_book, bob_file) = add_book(
            &db,
            "Bob Only",
            bob_coll.id,
            "sub/bob.epub",
            "epub",
            &epub,
            &bob_root,
            true,
        )
        .await;
        // One book, one file per private collection.
        let both_book = db
            .insert_book("Both Worlds", "both worlds", None, None, None, None, None)
            .await
            .unwrap();
        let both_alice_file = db
            .insert_file(
                both_book.id,
                alice_coll.id,
                "both-a.epub",
                "both-a.epub",
                "epub",
                epub.len() as i64,
                1,
                "fp-ba",
                None,
            )
            .await
            .unwrap();
        std::fs::write(alice_root.join("both-a.epub"), &epub).unwrap();
        let both_bob_file = db
            .insert_file(
                both_book.id,
                bob_coll.id,
                "both-b.epub",
                "both-b.epub",
                "epub",
                epub.len() as i64,
                1,
                "fp-bb",
                None,
            )
            .await
            .unwrap();
        std::fs::write(bob_root.join("both-b.epub"), &epub).unwrap();
        // Extension lying about content: `.epub` name, MOBI bytes.
        let (lying_book, lying_file) = add_book(
            &db,
            "Lying Epub",
            bob_coll.id,
            "lying.epub",
            "mobi",
            &mobi,
            &bob_root,
            true,
        )
        .await;
        // And the reverse: `.mobi` name, EPUB (zip) bytes.
        let (epub_lying_book, epub_lying_file) = add_book(
            &db,
            "Lying Mobi",
            bob_coll.id,
            "lying.mobi",
            "epub",
            &epub,
            &bob_root,
            true,
        )
        .await;
        // Present in the DB, absent on disk.
        let (ghost_book, ghost_file) = add_book(
            &db,
            "Ghost Book",
            bob_coll.id,
            "ghost.epub",
            "epub",
            &epub,
            &bob_root,
            false,
        )
        .await;
        // Present file + cover asset, but no cache file written.
        let (nocache_book, nocache_file) = add_book(
            &db,
            "No Cache Cover",
            bob_coll.id,
            "nocache.epub",
            "epub",
            &epub,
            &bob_root,
            true,
        )
        .await;
        let nocache_cover_name = "c".repeat(64) + ".png";
        db.upsert_asset(
            nocache_book.id,
            "cover",
            "orig",
            &nocache_cover_name,
            Some(nocache_file.id),
        )
        .await
        .unwrap();

        // Covers: bob_book from bob's own file; both_book only from
        // alice's file (bob sees the book via his own file, but must
        // not get the cover).
        let cache_dir = dir.path().join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();
        let bob_cover_name = "b".repeat(64) + ".png";
        std::fs::write(cache_dir.join(&bob_cover_name), png_bytes()).unwrap();
        db.upsert_asset(
            bob_book.id,
            "cover",
            "orig",
            &bob_cover_name,
            Some(bob_file.id),
        )
        .await
        .unwrap();
        let both_cover_name = "a".repeat(64) + ".png";
        std::fs::write(cache_dir.join(&both_cover_name), png_bytes()).unwrap();
        db.upsert_asset(
            both_book.id,
            "cover",
            "orig",
            &both_cover_name,
            Some(both_alice_file.id),
        )
        .await
        .unwrap();

        let (ah, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
        let alice_cookie = cookie_from(&ah);
        let (bh, _) = login_ok(app.clone(), "bob", "bob-password-123").await;
        let bob_cookie = cookie_from(&bh);
        seed_user(&db, "admin", "admin-password-123", "admin").await;

        FileFixture {
            _dir: dir,
            db,
            app,
            alice_cookie,
            bob_cookie,
            alice_book_uuid: alice_book.uuid,
            alice_file_id: alice_file.id,
            bob_book_uuid: bob_book.uuid,
            bob_file_id: bob_file.id,
            both_book_uuid: both_book.uuid,
            both_alice_file_id: both_alice_file.id,
            both_bob_file_id: both_bob_file.id,
            lying_book_uuid: lying_book.uuid,
            lying_file_id: lying_file.id,
            epub_lying_book_uuid: epub_lying_book.uuid,
            epub_lying_file_id: epub_lying_file.id,
            ghost_book_uuid: ghost_book.uuid,
            ghost_file_id: ghost_file.id,
            nocache_book_uuid: nocache_book.uuid,
        }
    }

    async fn seed_token(
        db: &libris_storage::Db,
        user_id: i64,
        scopes: &str,
        expires_at: Option<&str>,
    ) -> (libris_storage::TokenRow, String) {
        let (presented, prefix, token_hash) = libris_auth::mint_token();
        let row = db
            .create_token(user_id, "test", &prefix, &token_hash, scopes, expires_at)
            .await
            .unwrap();
        (row, presented)
    }

    const NONEXISTENT_UUID: &str = "00000000-0000-7000-8000-000000000000";

    #[tokio::test]
    async fn book_detail_visible_and_404_identical() {
        let fx = file_fixture().await;
        // Bob sees his own book, with only his own file listed.
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}", fx.bob_book_uuid),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["title"], "Bob Only");
        assert_eq!(v["uuid"], fx.bob_book_uuid);
        let files = v["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["id"], fx.bob_file_id);
        assert_eq!(files[0]["filename"], "bob.epub");
        // Shared book: each user sees only their own file.
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}", fx.both_book_uuid),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let files = v["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "bob must not see alice's file: {v}");
        assert_eq!(files[0]["filename"], "both-b.epub");
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}", fx.both_book_uuid),
            Some(&fx.alice_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["files"].as_array().unwrap().len(), 1);
        assert_eq!(v["files"][0]["filename"], "both-a.epub");

        // Invisible (alice's book, as bob) and nonexistent are identical.
        let (s1, h1, b1) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}", fx.alice_book_uuid),
            Some(&fx.bob_cookie),
        )
        .await;
        let (s2, h2, b2) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{NONEXISTENT_UUID}"),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s1, StatusCode::NOT_FOUND);
        assert_eq!(s2, StatusCode::NOT_FOUND);
        assert_eq!(b1, b2, "invisible and nonexistent must be byte-identical");
        assert_eq!(
            h1.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        assert_eq!(
            h2.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        let v: serde_json::Value = serde_json::from_slice(&b1).unwrap();
        assert_eq!(v["title"], "not_found");
        assert_eq!(v["status"], 404);
        // Unauthenticated is 401, never 404/403.
        let (s, _, _) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}", fx.bob_book_uuid),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn book_detail_hidden_is_404_identical() {
        let fx = file_fixture().await;
        let bob_book = fx.db.get_book_by_uuid(&fx.bob_book_uuid).await.unwrap();
        fx.db.set_book_hidden(bob_book.id, true).await.unwrap();
        let (s1, _, b1) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}", fx.bob_book_uuid),
            Some(&fx.bob_cookie),
        )
        .await;
        let (s2, _, b2) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{NONEXISTENT_UUID}"),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s1, StatusCode::NOT_FOUND);
        assert_eq!(s2, StatusCode::NOT_FOUND);
        assert_eq!(b1, b2, "hidden and nonexistent must be identical");
        // Even admins do not see hidden books in detail (list parity).
        let (ah, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
        let admin_cookie = cookie_from(&ah);
        let (s, _, _) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}", fx.bob_book_uuid),
            Some(&admin_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn download_happy_path_and_sniffed_mime() {
        let fx = file_fixture().await;
        let (s, h, body) = get_with_cookie(
            fx.app.clone(),
            &format!(
                "/api/v1/books/{}/files/{}/download",
                fx.bob_book_uuid, fx.bob_file_id
            ),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body, epub_bytes());
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/epub+zip")
        );
        assert_eq!(
            h.get("content-disposition").and_then(|v| v.to_str().ok()),
            Some("attachment; filename=\"bob.epub\"")
        );
        assert_eq!(
            h.get("content-length").and_then(|v| v.to_str().ok()),
            Some(epub_bytes().len().to_string().as_str())
        );
        assert_security_headers(&h);

        // `.epub` name, MOBI content: sniffed MIME wins over extension.
        let (s, h, body) = get_with_cookie(
            fx.app.clone(),
            &format!(
                "/api/v1/books/{}/files/{}/download",
                fx.lying_book_uuid, fx.lying_file_id
            ),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body, mobi_bytes());
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/x-mobipocket-ebook")
        );
        assert_eq!(
            h.get("content-disposition").and_then(|v| v.to_str().ok()),
            Some("attachment; filename=\"lying.epub\"")
        );

        // `.mobi` name, EPUB content: same, reversed.
        let (s, h, body) = get_with_cookie(
            fx.app.clone(),
            &format!(
                "/api/v1/books/{}/files/{}/download",
                fx.epub_lying_book_uuid, fx.epub_lying_file_id
            ),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body, epub_bytes());
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/epub+zip")
        );

        // Bob downloads his own file of the shared book.
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            &format!(
                "/api/v1/books/{}/files/{}/download",
                fx.both_book_uuid, fx.both_bob_file_id
            ),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body, epub_bytes());
        // Alice downloads her file of the shared book; admin his too.
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            &format!(
                "/api/v1/books/{}/files/{}/download",
                fx.both_book_uuid, fx.both_alice_file_id
            ),
            Some(&fx.alice_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body, epub_bytes());
        let (ah, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
        let admin_cookie = cookie_from(&ah);
        let (s, _, _) = get_with_cookie(
            fx.app.clone(),
            &format!(
                "/api/v1/books/{}/files/{}/download",
                fx.alice_book_uuid, fx.alice_file_id
            ),
            Some(&admin_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
    }

    #[tokio::test]
    async fn download_idor_cross_book_and_wrong_collection_are_404_identical() {
        let fx = file_fixture().await;
        // Reference 404: detail of an invisible book.
        let (_, _, detail_404) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}", fx.alice_book_uuid),
            Some(&fx.bob_cookie),
        )
        .await;
        let cases = [
            // Cross-book swap: bob's file id under alice's uuid.
            format!(
                "/api/v1/books/{}/files/{}/download",
                fx.alice_book_uuid, fx.bob_file_id
            ),
            // Right book, file in a collection bob cannot read.
            format!(
                "/api/v1/books/{}/files/{}/download",
                fx.both_book_uuid, fx.both_alice_file_id
            ),
            // Nonexistent file id.
            format!("/api/v1/books/{}/files/999999/download", fx.bob_book_uuid),
            // Non-numeric file id.
            format!("/api/v1/books/{}/files/abc/download", fx.bob_book_uuid),
            // Invisible book, its own file id.
            format!(
                "/api/v1/books/{}/files/{}/download",
                fx.alice_book_uuid, fx.alice_file_id
            ),
        ];
        for uri in &cases {
            let (s, h, b) = get_with_cookie(fx.app.clone(), uri, Some(&fx.bob_cookie)).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(
                b, detail_404,
                "{uri}: must be byte-identical to the detail 404"
            );
            assert_eq!(
                h.get("content-type").and_then(|v| v.to_str().ok()),
                Some("application/problem+json")
            );
            assert!(h.get("content-disposition").is_none(), "{uri}");
        }
    }

    #[tokio::test]
    async fn download_missing_on_disk_is_503() {
        let fx = file_fixture().await;
        // The book is visible (row says present); the disk file is absent.
        let (s, _, _) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}", fx.ghost_book_uuid),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (s, h, b) = get_with_cookie(
            fx.app.clone(),
            &format!(
                "/api/v1/books/{}/files/{}/download",
                fx.ghost_book_uuid, fx.ghost_file_id
            ),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "file_unavailable");
        assert_eq!(v["status"], 503);
    }

    #[tokio::test]
    async fn cover_requires_readable_source_file() {
        let fx = file_fixture().await;
        // Bob's own cover: served.
        let (s, h, body) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}/cover", fx.bob_book_uuid),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body, png_bytes());
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("image/png")
        );
        assert_security_headers(&h);
        // Shared book: cover sourced only from alice's file. Bob sees
        // the book via his own file but must not get the cover (404
        // identical to detail), alice gets it.
        let (_, _, detail_404) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}", fx.alice_book_uuid),
            Some(&fx.bob_cookie),
        )
        .await;
        let (s, _, b) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}/cover", fx.both_book_uuid),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_eq!(
            b, detail_404,
            "cover denial must be identical to detail 404"
        );
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}/cover", fx.both_book_uuid),
            Some(&fx.alice_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body, png_bytes());
        // Admin may read any cover source.
        let (ah, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
        let admin_cookie = cookie_from(&ah);
        let (s, _, _) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}/cover", fx.both_book_uuid),
            Some(&admin_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        // Invisible book and coverless book: same 404.
        for uuid in [&fx.alice_book_uuid, &fx.lying_book_uuid] {
            let (s, _, b) = get_with_cookie(
                fx.app.clone(),
                &format!("/api/v1/books/{uuid}/cover"),
                Some(&fx.bob_cookie),
            )
            .await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{uuid}");
            assert_eq!(b, detail_404);
        }
    }

    #[tokio::test]
    async fn cover_missing_cache_file_is_503() {
        let fx = file_fixture().await;
        let (s, h, b) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}/cover", fx.nocache_book_uuid),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "file_unavailable");
    }

    #[tokio::test]
    async fn bearer_token_happy_path_on_all_protected_routes() {
        let fx = file_fixture().await;
        let bob = fx.db.get_user_by_name("bob").await.unwrap();
        let (_row, token) = seed_token(&fx.db, bob.id, r#"["read"]"#, None).await;
        // /me
        let (s, _, body) =
            get_with_auth(fx.app.clone(), "/api/v1/auth/me", None, Some(&token)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["username"], "bob");
        // /books matches the cookie result exactly.
        let (s, _, bearer_books) =
            get_with_auth(fx.app.clone(), "/api/v1/books", None, Some(&token)).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _, cookie_books) =
            get_with_cookie(fx.app.clone(), "/api/v1/books", Some(&fx.bob_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(bearer_books, cookie_books);
        // Detail, download, cover all accept the token.
        let (s, _, _) = get_with_auth(
            fx.app.clone(),
            &format!("/api/v1/books/{}", fx.bob_book_uuid),
            None,
            Some(&token),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (s, _, body) = get_with_auth(
            fx.app.clone(),
            &format!(
                "/api/v1/books/{}/files/{}/download",
                fx.bob_book_uuid, fx.bob_file_id
            ),
            None,
            Some(&token),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body, epub_bytes());
        let (s, _, body) = get_with_auth(
            fx.app.clone(),
            &format!("/api/v1/books/{}/cover", fx.bob_book_uuid),
            None,
            Some(&token),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body, png_bytes());
        // A token still cannot read another user's files.
        let (s, _, _) = get_with_auth(
            fx.app.clone(),
            &format!("/api/v1/books/{}", fx.alice_book_uuid),
            None,
            Some(&token),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        // Logout with a bearer token is a no-op 204; token stays valid.
        let b = axum::http::Request::builder()
            .method("POST")
            .uri("/api/v1/auth/logout")
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        let res = fx
            .app
            .clone()
            .oneshot(b.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NO_CONTENT);
        let (s, _, _) = get_with_auth(fx.app.clone(), "/api/v1/auth/me", None, Some(&token)).await;
        assert_eq!(s, StatusCode::OK, "bearer logout must not revoke the token");
    }

    #[tokio::test]
    async fn bearer_failures_are_identical_401() {
        let fx = file_fixture().await;
        let bob = fx.db.get_user_by_name("bob").await.unwrap();
        let (_expired_row, expired) =
            seed_token(&fx.db, bob.id, r#"["read"]"#, Some("2000-01-01 00:00:00")).await;
        let (revoked_row, revoked) = seed_token(&fx.db, bob.id, r#"["read"]"#, None).await;
        fx.db.revoke_token(revoked_row.id).await.unwrap();
        let (_write_row, write_only) = seed_token(&fx.db, bob.id, r#"["write"]"#, None).await;
        let garbage = format!("libris_{}", "0".repeat(64));

        // Reference: the cookie failure shape.
        let (s0, _, ref_body) = get_with_cookie(
            fx.app.clone(),
            "/api/v1/auth/me",
            Some("libris_session=deadbeef"),
        )
        .await;
        assert_eq!(s0, StatusCode::UNAUTHORIZED);
        let cases: Vec<(&str, Option<String>)> = vec![
            ("garbage token", Some(garbage)),
            ("expired token", Some(expired)),
            ("revoked token", Some(revoked)),
            ("write-only (out of scope) token", Some(write_only)),
            ("empty bearer value", Some(String::new())),
        ];
        for (label, token) in &cases {
            for uri in [
                "/api/v1/auth/me",
                "/api/v1/books",
                &format!("/api/v1/books/{}", fx.bob_book_uuid),
                &format!(
                    "/api/v1/books/{}/files/{}/download",
                    fx.bob_book_uuid, fx.bob_file_id
                ),
                &format!("/api/v1/books/{}/cover", fx.bob_book_uuid),
            ] {
                let (s, h, b) = get_with_auth(fx.app.clone(), uri, None, token.as_deref()).await;
                assert_eq!(s, StatusCode::UNAUTHORIZED, "{label} on {uri}");
                assert_eq!(
                    b, ref_body,
                    "{label} on {uri} must match the cookie failure"
                );
                assert_eq!(
                    h.get("content-type").and_then(|v| v.to_str().ok()),
                    Some("application/problem+json")
                );
                let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
                assert_eq!(v["title"], "unauthenticated");
                assert_eq!(v["status"], 401);
            }
        }
        // Bearer precedence (stricter choice, fail closed): an invalid
        // bearer token does not fall back to a valid session cookie.
        let (s, _, _) = get_with_auth(
            fx.app.clone(),
            "/api/v1/auth/me",
            Some(&fx.bob_cookie),
            Some(&format!("libris_{}", "0".repeat(64))),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::UNAUTHORIZED,
            "bad bearer + good cookie must still be 401"
        );
        // A non-Bearer Authorization scheme is likewise a hard 401.
        let res = fx
            .app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/v1/auth/me")
                    .header(header::AUTHORIZATION, "Basic YWxpY2U6cHc=")
                    .header(header::COOKIE, &fx.bob_cookie)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn bearer_token_of_disabled_user_is_401() {
        let fx = file_fixture().await;
        let bob = fx.db.get_user_by_name("bob").await.unwrap();
        let (_row, token) = seed_token(&fx.db, bob.id, r#"["read"]"#, None).await;
        let (s, _, _) = get_with_auth(fx.app.clone(), "/api/v1/auth/me", None, Some(&token)).await;
        assert_eq!(s, StatusCode::OK);
        fx.db.disable_user(bob.id, true).await.unwrap();
        let (s, _, b) = get_with_auth(fx.app.clone(), "/api/v1/auth/me", None, Some(&token)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "unauthenticated");
    }
}
