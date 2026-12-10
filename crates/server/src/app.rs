//! HTTP API (Phase 3).
//!
//! - `GET /healthz`: liveness, no DB touch.
//! - `GET /readyz`: opens `data_dir/db.sqlite` read-only via
//!   [`libris_storage::Db::open_read_only`] + `integrity_check`.
//! - `GET /openapi.json`: utoipa OpenAPI scaffold.
//! - `POST /api/v1/auth/login`, `POST /api/v1/auth/logout`,
//!   `GET /api/v1/auth/me`: opaque cookie sessions (see `libris-auth`).
//! - `GET /api/v1/collections`, `GET /api/v1/books`: authz-filtered reads.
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
    extract::{ConnectInfo, Query, State},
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

#[derive(Debug, Clone, OpenApi)]
#[openapi(
    info(title = "LibrisGratiaLibris API", version = env!("CARGO_PKG_VERSION"), description = "Library API (Phase 3: health + auth sessions + authz-filtered reads)"),
    paths(
        healthz, readyz,
        login, logout, me,
        list_collections, list_books
    ),
    components(schemas(
        Health,
        ProblemDetails,
        LoginRequest,
        CurrentUser,
        CollectionDto,
        BookDto,
        BookListResponse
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

async fn authenticated_user(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<libris_auth::AuthnContext, Response> {
    let secret = session_secret(headers).ok_or_else(unauthenticated)?;
    let db = state.db.as_ref().ok_or_else(db_unavailable)?;
    let authz = libris_auth::DbAuthz::new(db.clone());
    match authz
        .authenticate(libris_auth::Presented::SessionCookie(secret))
        .await
    {
        Ok(ctx) => Ok(ctx),
        // Disabled and invalid/expired sessions are indistinguishable over
        // HTTP: no account-state enumeration.
        Err(libris_auth::AuthError::InvalidCredentials | libris_auth::AuthError::Disabled) => {
            Err(unauthenticated())
        }
        Err(e) => {
            tracing::warn!(error = %e, "session authentication failed");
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
    // Logout is a protected route: it requires a valid session.
    let secret = match session_secret(&headers) {
        Some(s) => s,
        None => return unauthenticated(),
    };
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    // Validate first so expired/unknown cookies are still 401; delete is
    // idempotent either way.
    let authz = libris_auth::DbAuthz::new(db.clone());
    match authz
        .authenticate(libris_auth::Presented::SessionCookie(secret.clone()))
        .await
    {
        Ok(_) => {}
        Err(libris_auth::AuthError::InvalidCredentials | libris_auth::AuthError::Disabled) => {
            return unauthenticated();
        }
        Err(e) => {
            tracing::warn!(error = %e, "logout authentication failed");
            return internal_error();
        }
    }
    if let Err(e) = libris_auth::delete_session_by_secret(db, &secret).await {
        tracing::warn!(error = %e, "session deletion failed");
        return internal_error();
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
    problem(StatusCode::NOT_FOUND, "not_found", "resource not found")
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
}
