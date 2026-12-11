//! HTTP API (Phase 3).
//!
//! - `GET /healthz`: liveness, no DB touch.
//! - `GET /readyz`: opens `data_dir/db.sqlite` read-only via
//!   [`lgl_storage::Db::open_read_only`] + `integrity_check`.
//! - `GET /openapi.json`: utoipa OpenAPI scaffold.
//! - `POST /api/v1/auth/login`, `POST /api/v1/auth/logout`,
//!   `GET /api/v1/auth/me`: opaque cookie sessions (see `lgl-auth`).
//! - `GET /api/v1/collections`, `GET /api/v1/books`: authz-filtered reads.
//! - `GET /api/v1/books/{uuid}`, `.../files/{file_id}/download`,
//!   `GET /api/v1/books/{uuid}/cover`: per-object reads behind the same
//!   SQL policy as the list views (invisible and nonexistent ids are an
//!   identical 404; downloads are per-file and IDOR-safe; a cover is
//!   served only when its source file is readable by the caller).
//! - `GET /api/v1/search`, `GET /api/v1/books/missing`,
//!   `GET /api/v1/duplicates`: FTS search, missing-file and
//!   duplicate-group listings, all filtered in SQL exactly like the book
//!   list (totals and facet counts are post-filter; plan section 7).
//! - `GET/POST /api/v1/shelves`, per-shelf book add/remove (single +
//!   all-or-nothing batch): per-user
//!   shelves, own rows only (no shelf-share mechanism exists yet — the
//!   `shared` flag is stored but grants nothing; another user's shelf
//!   uuid is an identical 404, never 403).
//! - `PATCH /api/v1/books/{uuid}`, `POST /api/v1/books/bulk-edit`:
//!   scalar + relation metadata edits (authors/tags/identifiers full
//!   replacement) requiring write on >=1 collection of the book;
//!   Calibre-locked fields are rejected 422 `locked_field`; bulk edits
//!   are all-or-nothing (422 if any book is not editable) and audited
//!   through the transactional outbox.
//! - `POST /api/v1/books/merge`, `POST /api/v1/books/{uuid}/split`:
//!   merge (N books -> 1 survivor: Calibre-locked wins else most-recent
//!   per field, title/series pairs, unioned authors/tags/identifiers,
//!   most-recent-wins per-user state, unioned shelves, hidden losers +
//!   `provenance_json` on both sides) and split (files -> new book copy;
//!   user state follows the file named by `progress_json`, shelves stay
//!   with the source). Both require write on *every* collection holding
//!   any file of any involved book; any invisible/nonexistent/hidden
//!   book or missing write rejects the whole request 422
//!   `not_editable` with zero writes (same all-or-nothing policy as
//!   bulk-edit), and both audit through the transactional outbox
//!   (`book.merged` / `book.split`).
//! - `GET /opds`, `GET /opds/collections/{uuid}`: OPDS 1.2 Atom feeds
//!   (see `crate::opds`) on the same SQL policy as the REST list views.
//! - `GET /api/v1/events`: SSE realtime (see `crate::events`) fed from
//!   the transactional outbox, filtered per subscriber.
//!
//! State-changing routes additionally require the token `write` scope
//! when a bearer token is presented (a read-scoped token fails with the
//! identical 401 as every other token failure); sessions carry full
//! user rights. Effective token requirement for writes is therefore
//! `read` (from [`authenticated_user`]) plus `write`.
//!
//! Authentication on protected routes is either the session cookie or an
//! `Authorization: Bearer lgl_...` API token (see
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

use crate::events::events_stream;
use crate::opds::{opds_collection_acquisition, opds_navigation, opds_opensearch_description};
use axum::{
    Json, Router,
    body::Body,
    extract::{ConnectInfo, Path, Query, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use lgl_api::{ApiError, Health, ProblemDetails};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tower_http::set_header::SetResponseHeaderLayer;
use utoipa::{IntoParams, OpenApi, ToSchema};

const SESSION_COOKIE: &str = "lgl_session";
const SESSION_COOKIE_MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;
const MAX_LOGIN_ATTEMPTS: u32 = 5;
const LOGIN_WINDOW: Duration = Duration::from_secs(60);
const LOGIN_MAX_KEYS: usize = 1024;
pub(crate) const DEFAULT_BOOK_LIMIT: i64 = 50;
pub(crate) const MAX_BOOK_LIMIT: i64 = 200;
/// Hard cap for `POST /api/v1/books/bulk-edit` (documented in the API
/// description; larger batches are 400 `invalid_input`).
const MAX_BULK_EDIT: usize = 100;
/// Hard cap for `POST /api/v1/books/merge` (plan section 11: at most 20
/// books per merge; larger requests are 400 `invalid_input`).
const MAX_MERGE_BOOKS: usize = 20;
/// Hard cap for `POST /api/v1/shelves/{uuid}/books/batch` (same policy
/// as bulk-edit; larger batches are 400 `invalid_input`).
const MAX_SHELF_BATCH: usize = 100;
/// Hard cap for the search `q` parameter (characters, before trimming).
const MAX_SEARCH_QUERY_LEN: usize = 500;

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

pub(crate) fn account_key(username: &str) -> String {
    username.to_ascii_lowercase()
}

#[derive(Debug, Clone)]
pub struct AppState {
    pub data_dir: PathBuf,
    pub(crate) db: Option<lgl_storage::Db>,
    pub(crate) https_enforced: bool,
    /// Explicit, loud opt-in for HTTP Basic over plain HTTP on a trusted
    /// LAN (`allow_basic_over_http_lan` in config). OPDS Basic is allowed
    /// when `https_enforced` (TLS terminated externally) or when this
    /// LAN flag is set; otherwise Basic is refused with 401 (see
    /// `crate::opds`).
    pub(crate) allow_basic_over_http_lan: bool,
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
            allow_basic_over_http_lan: false,
            login_guard: Arc::new(LoginGuard::default_guard()),
        }
    }

    #[allow(dead_code)]
    pub fn with_db(data_dir: PathBuf, db: lgl_storage::Db, https_enforced: bool) -> Self {
        Self::with_db_and_basic(data_dir, db, https_enforced, false)
    }

    pub fn with_db_and_basic(
        data_dir: PathBuf,
        db: lgl_storage::Db,
        https_enforced: bool,
        allow_basic_over_http_lan: bool,
    ) -> Self {
        Self {
            data_dir,
            db: Some(db),
            https_enforced,
            allow_basic_over_http_lan,
            login_guard: Arc::new(LoginGuard::default_guard()),
        }
    }

    /// OPDS HTTP Basic shares the login rate limiter (per-IP and
    /// per-account, bounded map). Only Basic failures/successes go
    /// through these; bearer-token and cookie requests never touch the
    /// limiter.
    pub(crate) fn login_guard_check(&self, ip: &str, account: &str) -> Option<u64> {
        self.login_guard.check(ip, account)
    }

    pub(crate) fn login_guard_record_failure(&self, ip: &str, account: &str) {
        self.login_guard.record_failure(ip, account);
    }

    pub(crate) fn login_guard_record_success(&self, account: &str) {
        self.login_guard.record_success(account);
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
    /// Display fallback for books with no metadata: basename (never a
    /// path) of the first `present` file the caller may read (same
    /// `collection_access` rule as the list filter — the lookup is
    /// filtered before the pick, never a global first file), or `null`
    /// when the caller can read no file of the book. Clients render
    /// `title || file_name || "Untitled"`.
    #[schema(example = "metadata-less-book.epub")]
    pub file_name: Option<String>,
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
    /// Display fallback, same rule as [`BookDto::file_name`]: basename
    /// (never a path) of the first `present` file the caller may read,
    /// or `null` when none is readable. Clients render
    /// `title || file_name || "Untitled"`.
    #[schema(example = "metadata-less-book.epub")]
    pub file_name: Option<String>,
    /// Tags for the book, ordered by name (empty when none).
    pub tags: Vec<String>,
    /// Identifiers for the book as a scheme → value map (empty when none).
    pub identifiers: std::collections::BTreeMap<String, String>,
    /// Only files the caller may read (present + readable collection).
    pub files: Vec<BookFileDto>,
}

#[derive(Debug, Clone, Default, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub struct SearchQuery {
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SearchHitDto {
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
    /// Display fallback, same rule as [`BookDto::file_name`]: basename
    /// (never a path) of the first `present` file the caller may read,
    /// or `null` when none is readable.
    #[schema(example = "metadata-less-book.epub")]
    pub file_name: Option<String>,
    pub rank: f64,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct FacetCountDto {
    pub name: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SearchFacetsDto {
    pub authors: Vec<FacetCountDto>,
    pub series: Vec<FacetCountDto>,
    pub languages: Vec<FacetCountDto>,
    pub formats: Vec<FacetCountDto>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SearchResponse {
    pub items: Vec<SearchHitDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
    /// Aggregates over the whole post-filter match set (before
    /// pagination), capped at 100 values per facet type. Never computed
    /// over inaccessible books.
    pub facets: SearchFacetsDto,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ShelfDto {
    pub uuid: String,
    pub name: String,
    pub shared: bool,
    /// Count of visible books on the shelf (post-filter).
    pub book_count: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ShelfDetailDto {
    pub uuid: String,
    pub name: String,
    pub shared: bool,
    pub book_count: i64,
    /// Visible books on the shelf, in shelf order.
    pub books: Vec<BookDto>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateShelfRequest {
    pub name: String,
    #[serde(default)]
    pub shared: bool,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ShelfBookRequest {
    pub book_uuid: String,
}

/// Batch add: `book_uuids` are de-duplicated (first occurrence wins)
/// and already-present books are no-ops (idempotent). At most 100
/// entries; an empty, oversized, or blank-entry batch is 400
/// `invalid_input`. Any invisible/nonexistent uuid rejects the whole
/// batch 422 `not_addable` with zero writes (all-or-nothing, same
/// semantics as bulk-edit).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"book_uuids": ["00000000-0000-7000-8000-000000000001", "00000000-0000-7000-8000-000000000002"]}))] // inline example
pub struct ShelfBooksBatchRequest {
    pub book_uuids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MissingItemDto {
    pub book_uuid: String,
    pub title: String,
    pub file_id: i64,
    /// Stored file name only (never a server path).
    pub filename: String,
    pub missing_since: Option<String>,
    pub collection_uuid: String,
    pub collection_name: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MissingResponse {
    pub items: Vec<MissingItemDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DuplicateFileDto {
    pub book_uuid: String,
    pub title: String,
    pub file_id: i64,
    /// Stored file name only (never a server path).
    pub filename: String,
    pub format: String,
    pub collection_uuid: String,
    pub collection_name: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DuplicateGroupDto {
    pub content_hash: String,
    pub book_count: i64,
    pub file_count: i64,
    pub files: Vec<DuplicateFileDto>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DuplicatesResponse {
    pub groups: Vec<DuplicateGroupDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

/// Metadata patch (scalars + relations). Every field is optional:
/// absent means unchanged, explicit `null` clears the field (scalar
/// nullable fields) or the relation (empty list/map), a value sets it.
/// Relation fields mirror the formats/storage layer exactly: `authors`
/// is a list of author names in order (OPF creators, `book_authors`),
/// `tags` is a list of tag names (OPF subjects, `book_tags`), and
/// `identifiers` is a scheme → value map (OPF identifiers, the
/// `identifiers` table). Unknown fields are rejected 400.
/// `title_sort` is never accepted: it is recomputed from `title`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BookPatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub series: Option<Option<String>>,
    #[serde(default)]
    pub series_index: Option<Option<f64>>,
    #[serde(default)]
    pub publisher: Option<Option<String>>,
    #[serde(default)]
    pub pubdate: Option<Option<String>>,
    #[serde(default)]
    pub language: Option<Option<String>>,
    #[serde(default)]
    pub description: Option<Option<String>>,
    #[serde(default)]
    pub source_rating: Option<Option<i64>>,
    /// Full replacement author list in order; `[]` or `null` clears.
    #[serde(default)]
    pub authors: Option<Option<Vec<String>>>,
    /// Full replacement tag list; `[]` or `null` clears.
    #[serde(default)]
    pub tags: Option<Option<Vec<String>>>,
    /// Full replacement identifier map (scheme → value); `{}` or `null`
    /// clears.
    #[serde(default)]
    pub identifiers: Option<Option<std::collections::BTreeMap<String, String>>>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BulkEditRequest {
    pub uuids: Vec<String>,
    pub patch: BookPatch,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BulkEditResponse {
    pub updated: i64,
    pub uuids: Vec<String>,
}

/// Merge request: `book_uuids` are de-duplicated (first occurrence
/// wins). The survivor is `into` when given (it must appear in
/// `book_uuids`), otherwise the first listed uuid. At most 20 entries
/// (else 400); fewer than 2 distinct books is 400. Any
/// invisible/nonexistent/hidden book or missing write on any affected
/// collection rejects the whole merge 422 `not_editable` with zero
/// writes (all-or-nothing, same semantics as bulk-edit).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"book_uuids": ["00000000-0000-7000-8000-000000000001", "00000000-0000-7000-8000-000000000002"]}))]
pub struct MergeRequest {
    pub book_uuids: Vec<String>,
    #[serde(default)]
    pub into: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MergeResponse {
    pub survivor_uuid: String,
    /// The absorbed (now hidden) books, in listed order.
    pub merged_from: Vec<String>,
}

/// Split request: `file_ids` are `book_files.id` rows of the source
/// book (de-duplicated, first occurrence wins). Every id must name a
/// `present` file of the source and at least one `present` file must
/// remain on the source (else 422 `not_editable`, generic — no oracle
/// on which id failed). An empty list is 400.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"file_ids": [1, 2]}))]
pub struct SplitRequest {
    pub file_ids: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SplitResponse {
    pub source_uuid: String,
    pub new_book_uuid: String,
    pub file_ids: Vec<i64>,
}

#[derive(Debug, Clone, OpenApi)]
#[openapi(
    info(title = "Libri gratia librorum API", version = env!("CARGO_PKG_VERSION"), description = "Library API (Phase 3: health + auth sessions + authz-filtered reads + book detail, per-file downloads, covers, bearer tokens, FTS search, missing/duplicate listings, per-user shelves, metadata edit (scalars + authors/tags/identifiers) + all-or-nothing bulk edit; OPDS 1.2 feeds (paginated) + OpenSearch description + SSE realtime on the same SQL policy)"),
    paths(
        healthz, readyz,
        login, logout, me,
        list_collections, list_books,
        book_detail, download_book_file, book_cover,
        search_books, list_missing, list_duplicates,
        list_shelves, create_shelf, get_shelf, delete_shelf,
        add_shelf_book, add_shelf_books_batch, remove_shelf_book,
        patch_book, bulk_edit_book, merge_books, split_book,
        crate::opds::opds_navigation,
        crate::opds::opds_collection_acquisition,
        crate::opds::opds_opensearch_description,
        crate::events::events_stream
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
        BookDetailDto,
        SearchHitDto,
        FacetCountDto,
        SearchFacetsDto,
        SearchResponse,
        ShelfDto,
        ShelfDetailDto,
        CreateShelfRequest,
        ShelfBookRequest,
        ShelfBooksBatchRequest,
        MissingItemDto,
        MissingResponse,
        DuplicateFileDto,
        DuplicateGroupDto,
        DuplicatesResponse,
        BookPatch,
        BulkEditRequest,
        BulkEditResponse,
        MergeRequest,
        MergeResponse,
        SplitRequest,
        SplitResponse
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

pub(crate) fn problem(status: StatusCode, code: &str, message: &str) -> Response {
    let err = ApiError::new(code, message);
    problem_response(status, err.to_problem_details(status.as_u16()))
}

pub(crate) fn unauthenticated() -> Response {
    problem(
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
        "authentication required",
    )
}

/// The one 404 every invisible-or-nonexistent object answers with:
/// book detail, download, and cover are byte-identical, so probing an
/// id cannot tell "exists but not yours" from "does not exist".
pub(crate) fn not_found_response() -> Response {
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

/// Visible to the caller but not writable by them (read-only access).
/// Book existence is already authorized to be revealed by the detail
/// read, so 403 here leaks nothing the caller cannot already see.
fn forbidden_response() -> Response {
    problem(StatusCode::FORBIDDEN, "forbidden", "not allowed")
}

/// A Calibre-locked field was targeted by an edit. The detail is
/// generic (it names no book and no field) in both single and bulk
/// edits, so the response cannot be used to probe locked fields of
/// books the caller cannot edit.
fn locked_field_response() -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "locked_field",
        "field is locked and cannot be edited",
    )
}

/// Bulk edit rejected because at least one listed book is not editable
/// by the caller (invisible, nonexistent, hidden, or not writable).
/// Generic detail: it never identifies which uuid failed, so a batch
/// cannot be used as an existence oracle for invisible books.
fn not_editable_response() -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_editable",
        "one or more books are not editable",
    )
}

/// Batch shelf-add rejected because at least one listed book is not
/// visible to the caller (invisible, nonexistent, or hidden). Generic
/// detail: it never identifies which uuid failed, so a batch cannot be
/// used as an existence oracle — the same rule as
/// [`not_editable_response`] for bulk edits. The shelf itself is still
/// the identical 404 for foreign/nonexistent uuids.
fn not_addable_response() -> Response {
    problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_addable",
        "one or more books are not addable to this shelf",
    )
}

/// State-changing routes: a presented bearer token must carry the
/// `write` scope (sessions carry full rights). Fails with the identical
/// 401 as every other token failure, never a distinct write error.
fn require_write_scope(ctx: &lgl_auth::AuthnContext) -> Result<(), Response> {
    match &ctx.token_scopes {
        None => Ok(()),
        Some(scopes) if scopes.iter().any(|s| s == "write") => Ok(()),
        Some(_) => Err(unauthenticated()),
    }
}

pub(crate) fn parse_pagination(limit: Option<i64>, offset: Option<i64>) -> (i64, i64) {
    let limit = limit.unwrap_or(DEFAULT_BOOK_LIMIT).clamp(1, MAX_BOOK_LIMIT);
    let offset = offset.unwrap_or(0).max(0);
    (limit, offset)
}

pub(crate) fn db_unavailable() -> Response {
    problem(
        StatusCode::SERVICE_UNAVAILABLE,
        "database_unavailable",
        "database is not ready",
    )
}

pub(crate) fn internal_error() -> Response {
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
        (status = 503, description = "Database not ready", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn readyz(State(state): State<AppState>) -> Response {
    let db_path = state.data_dir.join("db.sqlite");
    match lgl_storage::Db::open_read_only(&db_path).await {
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
    state.login_guard.record_success(&account);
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
async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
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
    description = "Collections visible to the caller. The `lgl_session` cookie is required. The server filesystem root is never exposed.",
    responses(
        (status = 200, description = "Visible collections", body = Vec<CollectionDto>),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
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
        (status = 400, description = "Invalid pagination parameters", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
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
            file_name: book_file_name(r.first_file_rel_path_raw.as_deref()),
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

fn book_dto(r: lgl_storage::VisibleBookRow) -> BookDto {
    BookDto {
        file_name: book_file_name(r.first_file_rel_path_raw.as_deref()),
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

/// Relation values for a detail response: the ordered author list
/// joined as the legacy `authors` string (position order, so a
/// multi-author edit round-trips deterministically), tags by name,
/// and identifiers as a scheme → value map.
async fn detail_relations(
    db: &lgl_storage::Db,
    book_id: i64,
) -> Result<
    (
        Option<String>,
        Vec<String>,
        std::collections::BTreeMap<String, String>,
    ),
    Response,
> {
    let author_names = db.book_author_names(book_id).await.map_err(|e| {
        tracing::warn!(error = %e, "book detail authors failed");
        internal_error()
    })?;
    let tag_names = db.book_tag_names(book_id).await.map_err(|e| {
        tracing::warn!(error = %e, "book detail tags failed");
        internal_error()
    })?;
    let pairs = db.book_identifiers(book_id).await.map_err(|e| {
        tracing::warn!(error = %e, "book detail identifiers failed");
        internal_error()
    })?;
    let authors = if author_names.is_empty() {
        None
    } else {
        Some(author_names.join(", "))
    };
    let identifiers = pairs
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();
    Ok((authors, tag_names, identifiers))
}

/// File name component of a stored relative path (the path itself is
/// never exposed or used as a filesystem path by the server: I/O goes
/// through `SecureCollectionFs` with the stored raw/norm pair).
pub(crate) fn file_basename(rel_path_raw: &str) -> &str {
    rel_path_raw.rsplit('/').next().unwrap_or(rel_path_raw)
}

/// `file_name` display fallback from the storage row's first readable
/// file's raw path: basename only (the raw path is never exposed), or
/// `None` when the caller can read no file (or the stored name is
/// empty, which the scanner never writes).
pub(crate) fn book_file_name(first_file_rel_path_raw: Option<&str>) -> Option<String> {
    first_file_rel_path_raw
        .map(file_basename)
        .map(str::to_string)
        .filter(|name| !name.is_empty())
}

#[utoipa::path(
    get,
    path = "/api/v1/books/{uuid}",
    tag = "books",
    description = "One book visible to the caller (same rule as the list: ≥1 present file in a readable collection; hidden excluded). Invisible and nonexistent uuids are an identical 404. `files` lists only files the caller may read.",
    params(("uuid" = String, Path, description = "Book uuid")),
    responses(
        (status = 200, description = "Visible book with its readable files", body = BookDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book not found or not visible (identical either way)", body = ProblemDetails, content_type = "application/problem+json")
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
    let (authors, tags, identifiers) = match detail_relations(db, row.id).await {
        Ok(v) => v,
        Err(resp) => return resp,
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
        authors,
        file_name: base.file_name,
        tags,
        identifiers,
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

/// MIME sniffed from the file's own bytes via `lgl-formats` handler
/// probes (never the extension, never stored metadata). Unknown content
/// is served as `application/octet-stream` (with `nosniff` + attachment
/// the client cannot be tricked into rendering it as anything else).
fn sniff_download_mime(head: &[u8]) -> &'static str {
    use lgl_formats::FormatHandler as _;
    let limits = lgl_formats::ParseLimits::default();
    if lgl_formats::epub::EpubHandler::new(limits.clone()).probe(head) {
        "application/epub+zip"
    } else if lgl_formats::mobi::MobiHandler::new(limits).probe(head) {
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
    fn spawn(mut file: lgl_collfs::OpenedFile, total: u64) -> Self {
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
    description = "Download one exact `book_files` row. The file must belong to the book AND sit in a collection the caller can read, else the identical 404 as book detail (IDOR-safe). MIME is sniffed from content, the file name is server-derived, and bytes stream from the single opened fd. A file that is authorized but missing on disk is 503 `file_unavailable`. Example: `Content-Type: application/epub+zip` with `Content-Disposition: attachment; filename=\"book.epub\"`.",
    params(("uuid" = String, Path, description = "Book uuid"), ("file_id" = i64, Path, description = "book_files row id")),
    responses(
        (status = 200, description = "File bytes (sniffed content type, attachment)", content((Vec<u8> = "application/epub+zip", example = json!([80, 75, 3, 4])), (Vec<u8> = "application/x-mobipocket-ebook"), (Vec<u8> = "application/octet-stream"))),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book/file not found or not readable (identical either way)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "File authorized but unavailable on disk", body = ProblemDetails, content_type = "application/problem+json")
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
    let fs = match lgl_collfs::open_collection(
        std::path::Path::new(&row.root_path),
        row.follow_symlinks,
    ) {
        Ok(fs) => fs,
        Err(e) => {
            tracing::warn!(error = %e, book_id = row.book_id, "collection root unavailable");
            return file_unavailable();
        }
    };
    let mut opened = match fs.open_read(&lgl_collfs::RelativePath {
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
    description = "Cover image for a visible book, served from the content-addressed cache (`<data_dir>/cache`). Served only when the cover's source file is readable by the caller; otherwise (and for invisible/nonexistent books) the identical 404 as book detail. A readable cover whose cache file is missing is 503 `file_unavailable`. Example: `Content-Type: image/png`.",
    params(("uuid" = String, Path, description = "Book uuid")),
    responses(
        (status = 200, description = "Cover PNG bytes", body = Vec<u8>, content_type = "image/png", example = json!([137, 80, 78, 71])),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book/cover not found or cover source not readable (identical either way)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "Cover authorized but cache file unavailable", body = ProblemDetails, content_type = "application/problem+json")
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

// ---- search / missing / duplicates (filtered like the book list) ----

#[utoipa::path(
    get,
    path = "/api/v1/search",
    tag = "search",
    description = "Full-text search over visible books (FTS5): only books with >=1 accessible present file match. `total` and `facets` are computed over the whole post-filter match set, before pagination, so inaccessible books leak through neither counts nor facet values. `q` is required and must be non-empty after trimming (else 400 `invalid_input`). Pagination is limit/offset like `/books`.",
    params(("q" = Option<String>, Query, description = "Full-text query (required, non-empty)"), ("limit" = Option<i64>, Query, description = "Page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Page offset (default 0)")),
    responses(
        (status = 200, description = "Search hits with post-filter total + facets", body = SearchResponse),
        (status = 400, description = "Missing/empty/oversized query", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn search_books(
    State(state): State<AppState>,
    headers: HeaderMap,
    query: Result<Query<SearchQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let params = match query {
        Ok(q) => q.0,
        Err(e) => {
            tracing::warn!(error = %e, "search query rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid search parameters",
            );
        }
    };
    let q = params.q.unwrap_or_default();
    if q.trim().is_empty() || q.chars().count() > MAX_SEARCH_QUERY_LEN {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "q is required and must be non-empty",
        );
    }
    let (limit, offset) = parse_pagination(params.limit, params.offset);
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let (rows, total, facets) = match db
        .search_visible_books(ctx.user_id, ctx.is_admin(), &q, limit, offset)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "search failed");
            return internal_error();
        }
    };
    let items: Vec<SearchHitDto> = rows
        .into_iter()
        .map(|r| SearchHitDto {
            file_name: book_file_name(r.first_file_rel_path_raw.as_deref()),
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
            rank: r.rank,
            snippet: r.snippet,
        })
        .collect();
    let facet = |v: Vec<lgl_storage::FacetCount>| {
        v.into_iter()
            .map(|f| FacetCountDto {
                name: f.name,
                count: f.count,
            })
            .collect::<Vec<_>>()
    };
    Json(SearchResponse {
        items,
        total,
        limit,
        offset,
        facets: SearchFacetsDto {
            authors: facet(facets.authors),
            series: facet(facets.series),
            languages: facet(facets.languages),
            formats: facet(facets.formats),
        },
    })
    .into_response()
}

#[utoipa::path(
    get,
    path = "/api/v1/books/missing",
    tag = "books",
    description = "Files marked missing in collections the caller may read (hidden books excluded). Filtered by collection access in SQL like search; the present-file test is deliberately not applied (a book whose only file is missing has no present file, and this listing is where it must be found).",
    params(("limit" = Option<i64>, Query, description = "Page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Page offset (default 0)")),
    responses(
        (status = 200, description = "Missing files with post-filter total", body = MissingResponse),
        (status = 400, description = "Invalid pagination parameters", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn list_missing(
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
            tracing::warn!(error = %e, "missing pagination rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid pagination parameters",
            );
        }
    };
    let (limit, offset) = parse_pagination(params.limit, params.offset);
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let (rows, total) = match db
        .list_visible_missing(ctx.user_id, ctx.is_admin(), limit, offset)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "missing list failed");
            return internal_error();
        }
    };
    let items: Vec<MissingItemDto> = rows
        .into_iter()
        .map(|r| MissingItemDto {
            book_uuid: r.book_uuid,
            title: r.title,
            file_id: r.file_id,
            filename: file_basename(&r.rel_path_raw).to_string(),
            missing_since: r.missing_since,
            collection_uuid: r.collection_uuid,
            collection_name: r.collection_name,
        })
        .collect();
    Json(MissingResponse {
        items,
        total,
        limit,
        offset,
    })
    .into_response()
}

#[utoipa::path(
    get,
    path = "/api/v1/duplicates",
    tag = "books",
    description = "Exact-duplicate groups (same full content hash on >=2 present files of non-hidden books). Filtered like search, strictly: a group is listed only when every present file carrying its hash is in a collection the caller may read, so a copy in another user's collection hides the whole group from both sides instead of leaking its existence through a partial group. Pagination is limit/offset over groups.",
    params(("limit" = Option<i64>, Query, description = "Group page size (default 50, max 200)"), ("offset" = Option<i64>, Query, description = "Group page offset (default 0)")),
    responses(
        (status = 200, description = "Duplicate groups with post-filter total", body = DuplicatesResponse),
        (status = 400, description = "Invalid pagination parameters", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn list_duplicates(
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
            tracing::warn!(error = %e, "duplicates pagination rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid pagination parameters",
            );
        }
    };
    let (limit, offset) = parse_pagination(params.limit, params.offset);
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let (groups, total) = match db
        .list_visible_duplicate_groups(ctx.user_id, ctx.is_admin(), limit, offset)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "duplicates list failed");
            return internal_error();
        }
    };
    let groups: Vec<DuplicateGroupDto> = groups
        .into_iter()
        .map(|g| {
            let file_count = g.files.len() as i64;
            DuplicateGroupDto {
                content_hash: g.content_hash,
                book_count: g.book_count,
                file_count,
                files: g
                    .files
                    .into_iter()
                    .map(|f| DuplicateFileDto {
                        book_uuid: f.book_uuid,
                        title: f.title,
                        file_id: f.file_id,
                        filename: file_basename(&f.rel_path_raw).to_string(),
                        format: f.format,
                        collection_uuid: f.collection_uuid,
                        collection_name: f.collection_name,
                    })
                    .collect(),
            }
        })
        .collect();
    Json(DuplicatesResponse {
        groups,
        total,
        limit,
        offset,
    })
    .into_response()
}

// ---- shelves (per-user; own rows only) ----

#[utoipa::path(
    get,
    path = "/api/v1/shelves",
    tag = "shelves",
    description = "The caller's own shelves (own rows only; admins included — shelf ownership is never widened). `book_count` counts visible books only, so it cannot leak book existence after access is revoked. No shelf-sharing mechanism exists yet: the `shared` flag is stored but grants nothing (see storage docs).",
    responses(
        (status = 200, description = "Own shelves", body = Vec<ShelfDto>),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn list_shelves(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let rows = match db.list_shelves(ctx.user_id, ctx.is_admin()).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "shelves list failed");
            return internal_error();
        }
    };
    let items: Vec<ShelfDto> = rows
        .into_iter()
        .map(|s| ShelfDto {
            uuid: s.uuid,
            name: s.name,
            shared: s.shared,
            book_count: s.book_count,
        })
        .collect();
    Json(items).into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/shelves",
    tag = "shelves",
    description = "Create a shelf owned by the caller. `name` must be 1-200 characters after trimming (no control characters). The `shared` flag is stored but grants nothing: there is no shelf-share mechanism yet and access stays own-only.",
    request_body = CreateShelfRequest,
    responses(
        (status = 201, description = "Shelf created", body = ShelfDto),
        (status = 400, description = "Invalid shelf name or body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn create_shelf(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<CreateShelfRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_write_scope(&ctx) {
        return resp;
    }
    let Json(req) = match body {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "create shelf body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "shelf name must be 1-200 characters",
        );
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let shelf = match db.create_shelf(ctx.user_id, name, req.shared).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "shelf creation failed");
            return internal_error();
        }
    };
    let dto = ShelfDto {
        uuid: shelf.uuid,
        name: shelf.name,
        shared: shelf.shared,
        book_count: 0,
    };
    (StatusCode::CREATED, Json(dto)).into_response()
}

#[utoipa::path(
    get,
    path = "/api/v1/shelves/{uuid}",
    tag = "shelves",
    description = "One owned shelf with its visible books in shelf order. Another user's shelf uuid and a nonexistent uuid are an identical 404 (never 403); book membership is re-checked on every read, so books the caller can no longer read drop out of the list and the count.",
    params(("uuid" = String, Path, description = "Shelf uuid")),
    responses(
        (status = 200, description = "Owned shelf with visible books", body = ShelfDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Shelf not found or not owned (identical either way)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn get_shelf(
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
    let shelf = match db.get_shelf(ctx.user_id, ctx.is_admin(), &uuid).await {
        Ok(Some(s)) => s,
        Ok(None) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "shelf read failed");
            return internal_error();
        }
    };
    let books = match db
        .visible_shelf_books(ctx.user_id, ctx.is_admin(), &uuid)
        .await
    {
        Ok(Some(b)) => b,
        Ok(None) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "shelf books read failed");
            return internal_error();
        }
    };
    let book_count = books.len() as i64;
    Json(ShelfDetailDto {
        uuid: shelf.uuid,
        name: shelf.name,
        shared: shelf.shared,
        book_count,
        books: books.into_iter().map(book_dto).collect(),
    })
    .into_response()
}

#[utoipa::path(
    delete,
    path = "/api/v1/shelves/{uuid}",
    tag = "shelves",
    description = "Delete an owned shelf (its book memberships go with it). Another user's shelf uuid and a nonexistent uuid are an identical 404.",
    params(("uuid" = String, Path, description = "Shelf uuid")),
    responses(
        (status = 204, description = "Shelf deleted"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Shelf not found or not owned (identical either way)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn delete_shelf(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_write_scope(&ctx) {
        return resp;
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    match db.delete_shelf(ctx.user_id, &uuid).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "shelf delete failed");
            internal_error()
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/shelves/{uuid}/books",
    tag = "shelves",
    description = "Add a visible book to an owned shelf (idempotent). A foreign shelf, a nonexistent shelf, an invisible book, and a nonexistent book are all the identical 404, so this endpoint is not an existence oracle.",
    params(("uuid" = String, Path, description = "Shelf uuid")),
    request_body = ShelfBookRequest,
    responses(
        (status = 204, description = "Book added to shelf"),
        (status = 400, description = "Invalid request body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Shelf/book not found or not accessible (identical either way)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn add_shelf_book(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
    body: Result<Json<ShelfBookRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_write_scope(&ctx) {
        return resp;
    }
    let Json(req) = match body {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "shelf add-book body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    let book_uuid = req.book_uuid.trim();
    if book_uuid.is_empty() {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "book_uuid is required",
        );
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    match db
        .add_book_to_shelf(ctx.user_id, ctx.is_admin(), &uuid, book_uuid)
        .await
    {
        Ok(lgl_storage::ShelfBookAdd::Added) => StatusCode::NO_CONTENT.into_response(),
        Ok(_) => not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "shelf add-book failed");
            internal_error()
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/shelves/{uuid}/books/batch",
    tag = "shelves",
    description = "Add several visible books to an owned shelf in one action (idempotent: already-present books are no-ops). All-or-nothing: a foreign/nonexistent shelf is the identical 404 as the single-add endpoint, while any invisible/nonexistent/hidden book in the batch rejects the whole request 422 `not_addable` (generic detail, never naming the failing uuid — same semantics as bulk-edit) with zero writes. Max batch size is 100 uuids (else 400 `invalid_input`); uuids are de-duplicated.",
    params(("uuid" = String, Path, description = "Shelf uuid")),
    request_body = ShelfBooksBatchRequest,
    responses(
        (status = 204, description = "All books added to shelf"),
        (status = 400, description = "Empty/oversized batch or invalid request body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Shelf not found or not owned (identical either way)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "A listed book is not visible to the caller (whole batch rejected, zero writes)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn add_shelf_books_batch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
    body: Result<Json<ShelfBooksBatchRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_write_scope(&ctx) {
        return resp;
    }
    let Json(req) = match body {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "shelf batch-add body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    if req.book_uuids.is_empty() || req.book_uuids.len() > MAX_SHELF_BATCH {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "book_uuids must contain between 1 and 100 entries",
        );
    }
    if req.book_uuids.iter().any(|u| u.trim().is_empty()) {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "book_uuids must all be non-empty",
        );
    }
    // De-duplicate trimmed uuids, preserving first-seen order.
    let mut seen = std::collections::HashSet::new();
    let mut book_uuids: Vec<String> = Vec::new();
    for u in &req.book_uuids {
        let trimmed = u.trim().to_string();
        if seen.insert(trimmed.clone()) {
            book_uuids.push(trimmed);
        }
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    match db
        .add_books_to_shelf(ctx.user_id, ctx.is_admin(), &uuid, &book_uuids)
        .await
    {
        Ok(lgl_storage::ShelfBookAdd::Added) => StatusCode::NO_CONTENT.into_response(),
        Ok(lgl_storage::ShelfBookAdd::ShelfNotFound) => not_found_response(),
        Ok(lgl_storage::ShelfBookAdd::BookNotVisible) => not_addable_response(),
        Err(e) => {
            tracing::warn!(error = %e, "shelf batch-add failed");
            internal_error()
        }
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/shelves/{uuid}/books/{book_uuid}",
    tag = "shelves",
    description = "Remove a book from an owned shelf. Idempotent and oracle-free: a foreign/nonexistent shelf is 404, but removing a book that is not on the shelf (or does not exist) is still 204, so removal cannot probe invisible books.",
    params(("uuid" = String, Path, description = "Shelf uuid"), ("book_uuid" = String, Path, description = "Book uuid")),
    responses(
        (status = 204, description = "Book removed (or already absent)"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Shelf not found or not owned (identical either way)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn remove_shelf_book(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((uuid, book_uuid)): Path<(String, String)>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_write_scope(&ctx) {
        return resp;
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    match db
        .remove_book_from_shelf(ctx.user_id, &uuid, &book_uuid)
        .await
    {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "shelf remove-book failed");
            internal_error()
        }
    }
}

// ---- metadata edits (write on >=1 collection of the book) ----

/// What a patch would write, fully merged with the book's current
/// values (absent fields keep their current value; explicit nulls and
/// empty relation lists in the patch are already resolved here).
/// Relation fields are `None` when the patch leaves them unchanged and
/// `Some(..)` (possibly empty) when the patch replaces them.
#[derive(Debug, Clone)]
struct MergedBook {
    id: i64,
    title: String,
    title_sort: String,
    series: Option<String>,
    series_index: Option<f64>,
    publisher: Option<String>,
    pubdate: Option<String>,
    language: Option<String>,
    description: Option<String>,
    source_rating: Option<i64>,
    authors: Option<Vec<String>>,
    tags: Option<Vec<String>>,
    identifiers: Option<Vec<(String, String)>>,
}

fn non_empty(s: &str) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

/// Relation normalization: trim each name, drop duplicates (first
/// occurrence wins), preserving order. Inputs are already validated,
/// so no entry is empty here.
fn normalize_name_list(raw: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for name in raw {
        let name = name.trim().to_string();
        if !name.is_empty() && seen.insert(name.clone()) {
            out.push(name);
        }
    }
    out
}

/// Identifier normalization: trim scheme/value, de-duplicate by
/// scheme (first wins), sorted by scheme for deterministic writes.
fn normalize_identifiers(
    map: &std::collections::BTreeMap<String, String>,
) -> Vec<(String, String)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (scheme, value) in map {
        let scheme = scheme.trim().to_string();
        let value = value.trim().to_string();
        if scheme.is_empty() || value.is_empty() || !seen.insert(scheme.clone()) {
            continue;
        }
        out.push((scheme, value));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn merged_patch(
    detail: &lgl_storage::VisibleBookRow,
    raw: &lgl_storage::BookRow,
    patch: &BookPatch,
) -> MergedBook {
    let title = match &patch.title {
        Some(t) => t.trim().to_string(),
        None => detail.title.clone(),
    };
    let title_sort = if patch.title.is_some() {
        lgl_formats::sort_key(&title)
    } else {
        detail.title_sort.clone()
    };
    let series = match &patch.series {
        Some(inner) => inner.as_deref().and_then(non_empty),
        None => detail.series_name.clone(),
    };
    let publisher = match &patch.publisher {
        Some(inner) => inner.as_deref().and_then(non_empty),
        None => detail.publisher_name.clone(),
    };
    MergedBook {
        id: detail.id,
        title,
        title_sort,
        series,
        series_index: match patch.series_index {
            Some(inner) => inner,
            None => detail.series_index,
        },
        publisher,
        pubdate: match &patch.pubdate {
            Some(inner) => inner.clone(),
            None => detail.pubdate.clone(),
        },
        language: match &patch.language {
            Some(inner) => inner.clone(),
            None => detail.language.clone(),
        },
        description: match &patch.description {
            Some(inner) => inner.clone(),
            None => raw.description.clone(),
        },
        source_rating: match patch.source_rating {
            Some(inner) => inner,
            None => detail.source_rating,
        },
        authors: match &patch.authors {
            None => None,
            Some(None) => Some(Vec::new()),
            Some(Some(list)) => Some(normalize_name_list(list)),
        },
        tags: match &patch.tags {
            None => None,
            Some(None) => Some(Vec::new()),
            Some(Some(list)) => Some(normalize_name_list(list)),
        },
        identifiers: match &patch.identifiers {
            None => None,
            Some(None) => Some(Vec::new()),
            Some(Some(map)) => Some(normalize_identifiers(map)),
        },
    }
}

impl MergedBook {
    async fn apply(&self, tx: &mut lgl_storage::Tx<'_>) -> Result<(), lgl_storage::StorageError> {
        tx.patch_book_metadata(
            self.id,
            &self.title,
            &self.title_sort,
            self.series.as_deref(),
            self.series_index,
            self.publisher.as_deref(),
            self.pubdate.as_deref(),
            self.language.as_deref(),
            self.description.as_deref(),
            self.source_rating,
        )
        .await?;
        if let Some(authors) = &self.authors {
            tx.replace_book_authors(self.id, authors).await?;
        }
        if let Some(tags) = &self.tags {
            tx.replace_book_tags(self.id, tags).await?;
        }
        if let Some(identifiers) = &self.identifiers {
            tx.replace_book_identifiers(self.id, identifiers).await?;
        }
        Ok(())
    }
}

fn patched_field_names(patch: &BookPatch) -> Vec<&'static str> {
    let mut out = Vec::new();
    if patch.title.is_some() {
        out.push("title");
    }
    if patch.series.is_some() {
        out.push("series");
    }
    if patch.series_index.is_some() {
        out.push("series_index");
    }
    if patch.publisher.is_some() {
        out.push("publisher");
    }
    if patch.pubdate.is_some() {
        out.push("pubdate");
    }
    if patch.language.is_some() {
        out.push("language");
    }
    if patch.description.is_some() {
        out.push("description");
    }
    if patch.source_rating.is_some() {
        out.push("source_rating");
    }
    if patch.authors.is_some() {
        out.push("authors");
    }
    if patch.tags.is_some() {
        out.push("tags");
    }
    if patch.identifiers.is_some() {
        out.push("identifiers");
    }
    out
}

fn validate_patch(patch: &BookPatch) -> Result<(), Response> {
    let invalid = || {
        problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "invalid metadata patch",
        )
    };
    if patched_field_names(patch).is_empty() {
        return Err(invalid());
    }
    let max = lgl_formats::ParseLimits::default().max_field_len;
    let check_str = |v: &str| -> Result<(), Response> {
        if v.len() > max || v.contains('\0') {
            Err(invalid())
        } else {
            Ok(())
        }
    };
    if let Some(title) = &patch.title {
        let title = title.trim();
        if title.is_empty() || title.len() > max || title.contains('\0') {
            return Err(invalid());
        }
    }
    for value in [
        &patch.series,
        &patch.publisher,
        &patch.pubdate,
        &patch.language,
        &patch.description,
    ] {
        if let Some(Some(s)) = value {
            check_str(s)?;
        }
    }
    if let Some(Some(idx)) = patch.series_index
        && !idx.is_finite()
    {
        return Err(invalid());
    }
    if let Some(Some(rating)) = patch.source_rating
        && !(0..=10).contains(&rating)
    {
        return Err(invalid());
    }
    // Relation fields: cap entry count (mirrors the formats layer's
    // per-field caps) and size per entry (same `max_field_len` as
    // scalars; identifier schemes use the parser's 128-byte cap).
    const MAX_RELATION_ENTRIES: usize = 100;
    for list in [&patch.authors, &patch.tags] {
        if let Some(Some(list)) = list {
            if list.len() > MAX_RELATION_ENTRIES {
                return Err(invalid());
            }
            for name in list {
                let name = name.trim();
                if name.is_empty() || name.len() > max || name.contains('\0') {
                    return Err(invalid());
                }
            }
        }
    }
    if let Some(Some(map)) = &patch.identifiers {
        if map.len() > MAX_RELATION_ENTRIES {
            return Err(invalid());
        }
        for (scheme, value) in map {
            let scheme = scheme.trim();
            let value = value.trim();
            if scheme.is_empty()
                || scheme.len() > 128
                || scheme.contains('\0')
                || value.is_empty()
                || value.len() > max
                || value.contains('\0')
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

/// Whether the patch touches any Calibre-locked field. Aliases mirror
/// the importer exactly (e.g. `series_index` is also locked by `series`,
/// and editing `title` also rewrites the derived `title_sort`).
fn patch_touches_locked(patch: &BookPatch, locked: &std::collections::HashSet<String>) -> bool {
    use lgl_calibre::is_locked_field;
    if patch.title.is_some()
        && (is_locked_field(locked, &["title"]) || is_locked_field(locked, &["title_sort", "sort"]))
    {
        return true;
    }
    if patch.series.is_some() && is_locked_field(locked, &["series", "series_id"]) {
        return true;
    }
    if patch.series_index.is_some() && is_locked_field(locked, &["series_index", "series"]) {
        return true;
    }
    if patch.publisher.is_some() && is_locked_field(locked, &["publisher", "publisher_id"]) {
        return true;
    }
    if patch.pubdate.is_some() && is_locked_field(locked, &["pubdate", "pub_date", "date"]) {
        return true;
    }
    if patch.language.is_some() && is_locked_field(locked, &["language", "lang", "languages"]) {
        return true;
    }
    if patch.description.is_some()
        && is_locked_field(locked, &["description", "comments", "comment"])
    {
        return true;
    }
    if patch.source_rating.is_some() && is_locked_field(locked, &["rating", "source_rating"]) {
        return true;
    }
    if patch.authors.is_some() && is_locked_field(locked, &["authors", "author", "author_sort"]) {
        return true;
    }
    if patch.tags.is_some() && is_locked_field(locked, &["tags", "tag"]) {
        return true;
    }
    if patch.identifiers.is_some() {
        if is_locked_field(locked, &["identifiers", "identifier"]) {
            return true;
        }
        // The importer also skips `isbn`-scheme values when `isbn` is
        // locked; an HTTP identifiers edit that carries an isbn scheme
        // is therefore locked as well (mirror, do not widen).
        let carries_isbn = match &patch.identifiers {
            Some(Some(map)) => map.keys().any(|k| k.trim().eq_ignore_ascii_case("isbn")),
            _ => false,
        };
        if carries_isbn && is_locked_field(locked, &["isbn"]) {
            return true;
        }
    }
    false
}

/// Locked check, failing closed on a corrupt lock shape: an unreadable
/// lock list must never widen what an edit may overwrite. The importer
/// skips such books; edits refuse them.
fn locked_check(patch: &BookPatch, raw: &lgl_storage::BookRow) -> Result<(), Response> {
    let locked = match lgl_calibre::locked_field_names(&raw.metadata_locked_json) {
        Ok(set) => set,
        Err(e) => {
            tracing::warn!(error = %e, book_id = raw.id, "unreadable metadata lock; edit refused");
            return Err(locked_field_response());
        }
    };
    if patch_touches_locked(patch, &locked) {
        return Err(locked_field_response());
    }
    Ok(())
}

/// Load a book for editing: `None` means invisible/nonexistent/hidden
/// (callers answer 404 single / 422 bulk); `writable=false` means
/// visible but read-only (403 single / 422 bulk).
async fn load_for_edit(
    db: &lgl_storage::Db,
    user_id: i64,
    is_admin: bool,
    book_uuid: &str,
) -> Result<Option<(lgl_storage::VisibleBookRow, lgl_storage::BookRow, bool)>, Response> {
    let detail = match db.visible_book_detail(user_id, is_admin, book_uuid).await {
        Ok(Some(d)) => d,
        Ok(None) => return Ok(None),
        Err(e) => {
            tracing::warn!(error = %e, "edit visibility check failed");
            return Err(internal_error());
        }
    };
    let writable = match db.book_is_writable(user_id, is_admin, book_uuid).await {
        Ok(w) => w,
        Err(e) => {
            tracing::warn!(error = %e, "edit write check failed");
            return Err(internal_error());
        }
    };
    let raw = match db.get_book_by_uuid(book_uuid).await {
        Ok(r) => r,
        Err(_) => return Ok(None),
    };
    Ok(Some((detail, raw, writable)))
}

#[utoipa::path(
    patch,
    path = "/api/v1/books/{uuid}",
    tag = "books",
    description = "Edit book metadata (scalars: title, series, series_index, publisher, pubdate, language, description, source_rating; relations: authors list in order, tags list, identifiers scheme→value map). Requires write on >=1 collection of the book; invisible/nonexistent/hidden uuids are the identical 404 as book detail, and a visible but read-only book is 403. Calibre-locked fields (including aliases, and title_sort when the title changes) are rejected 422 `locked_field`. Absent fields are unchanged, explicit null or an empty list/map clears the field, and title_sort is recomputed from a new title. Unknown fields are rejected 400. The edit and its outbox audit event commit atomically.",
    params(("uuid" = String, Path, description = "Book uuid")),
    request_body = BookPatch,
    responses(
        (status = 200, description = "Updated book with its readable files", body = BookDetailDto),
        (status = 400, description = "Invalid patch", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Book visible but not writable by the caller", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Book not found or not visible (identical either way)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "A patched field is locked", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn patch_book(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
    body: Result<Json<BookPatch>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_write_scope(&ctx) {
        return resp;
    }
    let Json(patch) = match body {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "patch body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    if let Err(resp) = validate_patch(&patch) {
        return resp;
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let loaded = match load_for_edit(db, ctx.user_id, ctx.is_admin(), &uuid).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some((detail, raw, writable)) = loaded else {
        return not_found_response();
    };
    if !writable {
        return forbidden_response();
    }
    if let Err(resp) = locked_check(&patch, &raw) {
        return resp;
    }
    let merged = merged_patch(&detail, &raw, &patch);
    let fields = patched_field_names(&patch);
    let mut tx = match db.transaction().await {
        Ok(tx) => tx,
        Err(e) => {
            tracing::warn!(error = %e, "edit transaction failed");
            return internal_error();
        }
    };
    if let Err(e) = merged.apply(&mut tx).await {
        tracing::warn!(error = %e, "metadata patch failed");
        return internal_error();
    }
    let payload = serde_json::json!({
        "book_uuid": uuid,
        "by_user_id": ctx.user_id,
        "fields": fields,
    })
    .to_string();
    if let Err(e) = tx.outbox_emit("book.metadata_edited", &payload).await {
        tracing::warn!(error = %e, "metadata edit audit failed");
        return internal_error();
    }
    if let Err(e) = tx.commit().await {
        tracing::warn!(error = %e, "metadata edit commit failed");
        return internal_error();
    }
    // Re-read through the same visibility policy for the response.
    let row = match db
        .visible_book_detail(ctx.user_id, ctx.is_admin(), &uuid)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return not_found_response(),
        Err(e) => {
            tracing::warn!(error = %e, "patched book re-read failed");
            return internal_error();
        }
    };
    let files = match db
        .visible_book_files(ctx.user_id, ctx.is_admin(), row.id)
        .await
    {
        Ok(files) => files,
        Err(e) => {
            tracing::warn!(error = %e, "patched book files failed");
            return internal_error();
        }
    };
    let (authors, tags, identifiers) = match detail_relations(db, row.id).await {
        Ok(v) => v,
        Err(resp) => return resp,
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
        authors,
        file_name: base.file_name,
        tags,
        identifiers,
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

#[utoipa::path(
    post,
    path = "/api/v1/books/bulk-edit",
    tag = "books",
    description = "Apply one metadata patch (scalars + relations: authors/tags/identifiers) to many books. Per-object checks: every listed book must be visible and writable by the caller. Default all-or-nothing: if any book is not editable (invisible, nonexistent, hidden, or not writable) the whole batch is rejected 422 `not_editable` with no partial writes, and the response never identifies which uuid failed. A patched Calibre-locked field on any book likewise rejects the whole batch 422 `locked_field`. Max batch size is 100 uuids (else 400). All edits plus one outbox audit event commit atomically.",
    request_body = BulkEditRequest,
    responses(
        (status = 200, description = "All books updated", body = BulkEditResponse),
        (status = 400, description = "Empty/oversized batch or invalid patch", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "A listed book is not editable, or a patched field is locked (whole batch rejected)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn bulk_edit_book(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<BulkEditRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_write_scope(&ctx) {
        return resp;
    }
    let Json(req) = match body {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "bulk-edit body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    if req.uuids.is_empty() || req.uuids.len() > MAX_BULK_EDIT {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "uuids must contain between 1 and 100 entries",
        );
    }
    if req.uuids.iter().any(|u| u.trim().is_empty()) {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "uuids must all be non-empty",
        );
    }
    if let Err(resp) = validate_patch(&req.patch) {
        return resp;
    }
    // De-duplicate, preserving first-seen order.
    let mut seen = std::collections::HashSet::new();
    let mut uuids: Vec<String> = Vec::new();
    for u in &req.uuids {
        if seen.insert(u.clone()) {
            uuids.push(u.clone());
        }
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    // Phase 1: visibility + write for every book, before any locked
    // check (locked status of an invisible book must never leak).
    let mut loaded: Vec<(lgl_storage::VisibleBookRow, lgl_storage::BookRow)> = Vec::new();
    for uuid in &uuids {
        let entry = match load_for_edit(db, ctx.user_id, ctx.is_admin(), uuid).await {
            Ok(v) => v,
            Err(resp) => return resp,
        };
        match entry {
            Some((detail, raw, true)) => loaded.push((detail, raw)),
            _ => return not_editable_response(),
        }
    }
    // Phase 2: locked fields for every book.
    for (_detail, raw) in &loaded {
        if let Err(resp) = locked_check(&req.patch, raw) {
            return resp;
        }
    }
    let merged: Vec<MergedBook> = loaded
        .iter()
        .map(|(detail, raw)| merged_patch(detail, raw, &req.patch))
        .collect();
    let fields = patched_field_names(&req.patch);
    let mut tx = match db.transaction().await {
        Ok(tx) => tx,
        Err(e) => {
            tracing::warn!(error = %e, "bulk-edit transaction failed");
            return internal_error();
        }
    };
    for book in &merged {
        if let Err(e) = book.apply(&mut tx).await {
            tracing::warn!(error = %e, "bulk metadata patch failed");
            return internal_error();
        }
    }
    let payload = serde_json::json!({
        "book_uuids": uuids,
        "by_user_id": ctx.user_id,
        "fields": fields,
    })
    .to_string();
    if let Err(e) = tx.outbox_emit("books.bulk_edited", &payload).await {
        tracing::warn!(error = %e, "bulk-edit audit failed");
        return internal_error();
    }
    if let Err(e) = tx.commit().await {
        tracing::warn!(error = %e, "bulk-edit commit failed");
        return internal_error();
    }
    let updated = merged.len() as i64;
    Json(BulkEditResponse { updated, uuids }).into_response()
}

// ---- merge / split (plan section 11 lifecycle) ----

/// One merge input book, fully loaded for conflict resolution.
struct MergeCandidate {
    detail: lgl_storage::VisibleBookRow,
    raw: lgl_storage::BookRow,
    authors: Vec<String>,
    tags: Vec<String>,
    identifiers: Vec<(String, String)>,
    locked: std::collections::HashSet<String>,
}

fn merge_str_present(value: Option<&str>) -> bool {
    value.is_some_and(|v| !v.trim().is_empty())
}

/// Pick the winning candidate for one single-value field: locked
/// holders first, then most-recently-updated, with ties going to the
/// survivor (then to the earliest listed). Only candidates whose value
/// is present (non-empty / `Some`) compete — an empty value never beats
/// a non-empty one, locked or not (the importer's fill-empty rule).
/// `value_present`/`value_locked` are indexed by candidate position.
fn merge_pick_winner(
    cands: &[MergeCandidate],
    survivor_idx: usize,
    value_present: &[bool],
    value_locked: &[bool],
) -> Option<usize> {
    // Locked holders first, then most-recent, ties to the survivor,
    // then earliest listed. Single pass: `value_present` already
    // excludes empties, so an empty never wins even when locked.
    let mut order: Vec<usize> = (0..cands.len()).filter(|&i| value_present[i]).collect();
    order.sort_by(|&a, &b| {
        value_locked[b]
            .cmp(&value_locked[a])
            .then_with(|| cands[b].raw.updated_at.cmp(&cands[a].raw.updated_at))
            .then_with(|| (b == survivor_idx).cmp(&(a == survivor_idx)))
            .then_with(|| a.cmp(&b))
    });
    order.first().copied()
}

fn merge_pick_option(
    cands: &[MergeCandidate],
    survivor_idx: usize,
    values: &[Option<String>],
    locked: &[bool],
) -> Option<String> {
    let present: Vec<bool> = values
        .iter()
        .map(|v| merge_str_present(v.as_deref()))
        .collect();
    merge_pick_winner(cands, survivor_idx, &present, locked).map(|i| values[i].clone().unwrap())
}

#[utoipa::path(
    post,
    path = "/api/v1/books/merge",
    tag = "books",
    description = "Merge 2–20 books into one survivor (plan section 11). The survivor is `into` when given (it must be listed), otherwise the first listed uuid. This is 200 with the survivor uuid in the body (not 204: 204 cannot carry the survivor or the merged-from list, and the caller needs both without an extra read). Requires write on *every* collection holding any file (present or missing) of *any* merged book (stricter than the single-edit >=1-collection rule); any invisible/nonexistent/hidden book or missing write rejects the whole merge 422 `not_editable` (generic detail, never names the failing uuid — no existence oracle) with zero writes. Metadata conflict rule per field: Calibre-locked wins (locked holders compete first), else the most-recently-updated book wins (ties: the survivor, then earliest listed); an empty value never beats a non-empty one. Title+title_sort and series+series_index resolve as pairs (title_sort is recomputed from the winning title). Authors/tags/identifiers are unioned when no holder locks them (identifiers union by scheme, most-recent value per scheme); a locked relation is authoritative — the most-recent locked holder's list/map wins outright. The survivor's locked fields become the union of all merged books' locked fields. Per-user ratings/progress: the whole `user_book_state` row of the most-recently-updated state per user wins (ties: the survivor). Shelves are unioned; every file (present and missing) joins the survivor; custom field values are copied; a survivor asset wins over a loser asset with the same (kind, variant). Losers are soft-hidden (not deleted) and provenance is recorded in `books.provenance_json`: the survivor accumulates `merged_from` loser uuids, each loser is stamped `merged_into_uuid`. The merge + one outbox audit event (`book.merged`) commit atomically. Idempotency: there is no idempotency key; a repeated identical request finds the losers hidden and returns the same generic 422 with zero additional writes (safe to retry — it rewrites nothing), so clients detect a completed merge by reading the survivor. Max 20 book uuids (else 400); fewer than 2 distinct books is 400.",
    request_body = MergeRequest,
    responses(
        (status = 200, description = "Merged; survivor uuid + absorbed uuids", body = MergeResponse),
        (status = 400, description = "Empty/oversized batch or `into` not listed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "A listed book is not mergeable (invisible/nonexistent/hidden or a collection is not writable), or a book's locks are corrupt (whole merge rejected, zero writes)", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn merge_books(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<MergeRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_write_scope(&ctx) {
        return resp;
    }
    let Json(req) = match body {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "merge body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    if req.book_uuids.is_empty() || req.book_uuids.len() > MAX_MERGE_BOOKS {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "book_uuids must contain between 1 and 20 entries",
        );
    }
    if req.book_uuids.iter().any(|u| u.trim().is_empty()) {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "book_uuids must all be non-empty",
        );
    }
    if let Some(into) = &req.into
        && into.trim().is_empty()
    {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "into must be non-empty when given",
        );
    }
    // De-duplicate, preserving first-seen order.
    let mut seen = std::collections::HashSet::new();
    let mut uuids: Vec<String> = Vec::new();
    for u in &req.book_uuids {
        if seen.insert(u.clone()) {
            uuids.push(u.clone());
        }
    }
    if uuids.len() < 2 {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "merging needs at least 2 distinct books",
        );
    }
    let survivor_uuid = match &req.into {
        Some(into) if !uuids.contains(into) => {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "into must be one of book_uuids",
            );
        }
        Some(into) => into.clone(),
        None => uuids[0].clone(),
    };
    let survivor_idx = uuids
        .iter()
        .position(|u| u == &survivor_uuid)
        .expect("survivor is listed");
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    // Phase 1: visibility for every book (never names the failing uuid).
    let mut cands: Vec<MergeCandidate> = Vec::with_capacity(uuids.len());
    let mut affected_collections: Vec<i64> = Vec::new();
    for uuid in &uuids {
        let detail = match db
            .visible_book_detail(ctx.user_id, ctx.is_admin(), uuid)
            .await
        {
            Ok(Some(d)) => d,
            Ok(None) => return not_editable_response(),
            Err(e) => {
                tracing::warn!(error = %e, "merge visibility check failed");
                return internal_error();
            }
        };
        let raw = match db.get_book_by_uuid(uuid).await {
            Ok(r) => r,
            Err(_) => return not_editable_response(),
        };
        let files = match db.list_book_files(raw.id).await {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(error = %e, "merge file list failed");
                return internal_error();
            }
        };
        for f in &files {
            if !affected_collections.contains(&f.collection_id) {
                affected_collections.push(f.collection_id);
            }
        }
        let authors = match db.book_author_names(raw.id).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "merge authors failed");
                return internal_error();
            }
        };
        let tags = match db.book_tag_names(raw.id).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "merge tags failed");
                return internal_error();
            }
        };
        let pairs = match db.book_identifiers(raw.id).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "merge identifiers failed");
                return internal_error();
            }
        };
        cands.push(MergeCandidate {
            detail,
            raw,
            authors,
            tags,
            identifiers: pairs,
            locked: std::collections::HashSet::new(),
        });
    }
    // Phase 1 (continued): write on *every* affected collection.
    match db
        .all_collections_writable(ctx.user_id, ctx.is_admin(), &affected_collections)
        .await
    {
        Ok(true) => {}
        Ok(false) => return not_editable_response(),
        Err(e) => {
            tracing::warn!(error = %e, "merge write check failed");
            return internal_error();
        }
    }
    // Phase 2: locked-field sets (corrupt shapes fail closed, like edits).
    for cand in &mut cands {
        match lgl_calibre::locked_field_names(&cand.raw.metadata_locked_json) {
            Ok(set) => cand.locked = set,
            Err(e) => {
                tracing::warn!(error = %e, book_id = cand.raw.id, "unreadable metadata lock; merge refused");
                return locked_field_response();
            }
        }
    }
    // Lock predicates (same aliases as the importer / single edit).
    let is_locked = |cand: &MergeCandidate, aliases: &[&str]| -> bool {
        lgl_calibre::is_locked_field(&cand.locked, aliases)
    };
    // Scalars (per-field, locked-then-recent; title + title_sort pair).
    let titles: Vec<Option<String>> = cands
        .iter()
        .map(|c| {
            let t = c.detail.title.trim();
            if t.is_empty() {
                None
            } else {
                Some(c.detail.title.clone())
            }
        })
        .collect();
    let title_locked: Vec<bool> = cands
        .iter()
        .map(|c| is_locked(c, &["title"]) || is_locked(c, &["title_sort", "sort"]))
        .collect();
    let title_present: Vec<bool> = titles.iter().map(|t| t.is_some()).collect();
    let title = merge_pick_winner(&cands, survivor_idx, &title_present, &title_locked)
        .map(|i| titles[i].clone().unwrap())
        .unwrap_or_else(|| cands[survivor_idx].detail.title.clone());
    let title_sort = lgl_formats::sort_key(&title);
    // Series pair: one winner supplies (name, index).
    let series_locked: Vec<bool> = cands
        .iter()
        .map(|c| {
            is_locked(c, &["series", "series_id"]) || is_locked(c, &["series_index", "series"])
        })
        .collect();
    let series_present: Vec<bool> = cands
        .iter()
        .map(|c| {
            merge_str_present(c.detail.series_name.as_deref()) || c.detail.series_index.is_some()
        })
        .collect();
    let series_winner = merge_pick_winner(&cands, survivor_idx, &series_present, &series_locked);
    let (series, series_index) = match series_winner {
        Some(i) => (
            cands[i]
                .detail
                .series_name
                .clone()
                .filter(|s| !s.trim().is_empty()),
            cands[i].detail.series_index,
        ),
        None => (None, None),
    };
    let pickup = |values: &[Option<String>], locked: &[bool]| -> Option<String> {
        merge_pick_option(&cands, survivor_idx, values, locked)
    };
    let publisher = pickup(
        &cands
            .iter()
            .map(|c| c.detail.publisher_name.clone())
            .collect::<Vec<_>>(),
        &cands
            .iter()
            .map(|c| is_locked(c, &["publisher", "publisher_id"]))
            .collect::<Vec<_>>(),
    );
    let pubdate = pickup(
        &cands
            .iter()
            .map(|c| c.detail.pubdate.clone())
            .collect::<Vec<_>>(),
        &cands
            .iter()
            .map(|c| is_locked(c, &["pubdate", "pub_date", "date"]))
            .collect::<Vec<_>>(),
    );
    let language = pickup(
        &cands
            .iter()
            .map(|c| c.detail.language.clone())
            .collect::<Vec<_>>(),
        &cands
            .iter()
            .map(|c| is_locked(c, &["language", "lang", "languages"]))
            .collect::<Vec<_>>(),
    );
    let description = pickup(
        &cands
            .iter()
            .map(|c| c.raw.description.clone())
            .collect::<Vec<_>>(),
        &cands
            .iter()
            .map(|c| is_locked(c, &["description", "comments", "comment"]))
            .collect::<Vec<_>>(),
    );
    let source_rating = {
        let values: Vec<Option<i64>> = cands.iter().map(|c| c.detail.source_rating).collect();
        let present: Vec<bool> = values.iter().map(|v| v.is_some()).collect();
        let locked: Vec<bool> = cands
            .iter()
            .map(|c| is_locked(c, &["rating", "source_rating"]))
            .collect();
        merge_pick_winner(&cands, survivor_idx, &present, &locked).map(|i| values[i].unwrap())
    };
    // Relations: locked holder authoritative, else union.
    let resolve_name_list = |lists: &[Vec<String>], locked: &[bool]| -> Vec<String> {
        let present: Vec<bool> = lists.iter().map(|l| !l.is_empty()).collect();
        // A locked holder's list is authoritative (most-recent locked
        // holder wins); unlocked lists are unioned below, never
        // winner-takes-all.
        if let Some(winner) = merge_pick_winner(&cands, survivor_idx, &present, locked)
            && locked[winner]
        {
            return lists[winner].clone();
        }
        let mut out: Vec<String> = Vec::new();
        let mut seen_names = std::collections::HashSet::new();
        // Survivor first, then losers in listed order.
        let order: Vec<usize> = {
            let mut v = vec![survivor_idx];
            for i in 0..cands.len() {
                if i != survivor_idx {
                    v.push(i);
                }
            }
            v
        };
        for &i in &order {
            for name in &lists[i] {
                if seen_names.insert(name.clone()) {
                    out.push(name.clone());
                }
            }
        }
        out
    };
    let authors = resolve_name_list(
        &cands.iter().map(|c| c.authors.clone()).collect::<Vec<_>>(),
        &cands
            .iter()
            .map(|c| is_locked(c, &["authors", "author", "author_sort"]))
            .collect::<Vec<_>>(),
    );
    let tags = resolve_name_list(
        &cands.iter().map(|c| c.tags.clone()).collect::<Vec<_>>(),
        &cands
            .iter()
            .map(|c| is_locked(c, &["tags", "tag"]))
            .collect::<Vec<_>>(),
    );
    let identifiers = {
        let maps: Vec<Vec<(String, String)>> =
            cands.iter().map(|c| c.identifiers.clone()).collect();
        let locked: Vec<bool> = cands
            .iter()
            .map(|c| {
                is_locked(c, &["identifiers", "identifier"])
                    || (is_locked(c, &["isbn"])
                        && c.identifiers
                            .iter()
                            .any(|(s, _)| s.trim().eq_ignore_ascii_case("isbn")))
            })
            .collect();
        let present: Vec<bool> = maps.iter().map(|m| !m.is_empty()).collect();
        // A locked holder's map is authoritative; unlocked maps are
        // unioned by scheme below, never winner-takes-all.
        let locked_winner = merge_pick_winner(&cands, survivor_idx, &present, &locked)
            .filter(|&winner| locked[winner]);
        if let Some(winner) = locked_winner {
            maps[winner].clone()
        } else {
            // Union by scheme: most-recent value per scheme wins
            // (ties: the survivor, then earliest listed).
            let mut by_scheme: std::collections::BTreeMap<String, (String, usize)> =
                std::collections::BTreeMap::new();
            for (i, map) in maps.iter().enumerate() {
                for (scheme, value) in map {
                    let key = scheme.clone();
                    let replace = match by_scheme.get(&key) {
                        None => true,
                        Some((_, j)) => {
                            let (cur, best) = (&cands[i].raw.updated_at, &cands[*j].raw.updated_at);
                            cur > best || (cur == best && i == survivor_idx && *j != survivor_idx)
                        }
                    };
                    if replace {
                        by_scheme.insert(key, (value.clone(), i));
                    }
                }
            }
            by_scheme
                .into_iter()
                .map(|(scheme, (value, _))| (scheme, value))
                .collect::<Vec<_>>()
        }
    };
    // Locked fields: union of every holder (never narrowed by a merge).
    let locked_union: std::collections::BTreeSet<String> = cands
        .iter()
        .flat_map(|c| c.locked.iter().cloned())
        .collect();
    let locked_json = serde_json::to_string(&locked_union.iter().collect::<Vec<_>>())
        .unwrap_or_else(|_| "[]".to_string());
    // Per-user state: most-recent row per user wins (ties: survivor).
    let book_ids: Vec<i64> = cands.iter().map(|c| c.raw.id).collect();
    let states = match db.list_user_book_states(&book_ids).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "merge state read failed");
            return internal_error();
        }
    };
    let mut winners: Vec<(i64, i64)> = Vec::new();
    {
        let mut by_user: std::collections::HashMap<i64, lgl_storage::UserBookStateRow> =
            std::collections::HashMap::new();
        for state in states {
            match by_user.get(&state.user_id) {
                None => {
                    by_user.insert(state.user_id, state);
                }
                Some(current) => {
                    let better = state.updated_at > current.updated_at
                        || (state.updated_at == current.updated_at
                            && state.book_id == cands[survivor_idx].raw.id
                            && current.book_id != cands[survivor_idx].raw.id);
                    if better {
                        by_user.insert(state.user_id, state);
                    }
                }
            }
        }
        for (user_id, state) in by_user {
            if state.book_id != cands[survivor_idx].raw.id {
                winners.push((user_id, state.book_id));
            }
        }
    }
    let loser_ids: Vec<i64> = cands
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != survivor_idx)
        .map(|(_, c)| c.raw.id)
        .collect();
    let loser_uuids: Vec<String> = uuids
        .iter()
        .filter(|u| *u != &survivor_uuid)
        .cloned()
        .collect();
    let resolved = lgl_storage::MergeResolved {
        title,
        title_sort,
        series,
        series_index,
        publisher,
        pubdate,
        language,
        description,
        source_rating,
        authors,
        tags,
        identifiers,
        locked_json,
    };
    let mut tx = match db.transaction().await {
        Ok(tx) => tx,
        Err(e) => {
            tracing::warn!(error = %e, "merge transaction failed");
            return internal_error();
        }
    };
    if let Err(e) = tx
        .merge_books(
            cands[survivor_idx].raw.id,
            &loser_ids,
            &loser_uuids,
            &resolved,
            &winners,
        )
        .await
    {
        tracing::warn!(error = %e, "merge failed");
        return internal_error();
    }
    let payload = serde_json::json!({
        "survivor_uuid": survivor_uuid,
        "merged_from": loser_uuids,
        "by_user_id": ctx.user_id,
    })
    .to_string();
    if let Err(e) = tx.outbox_emit("book.merged", &payload).await {
        tracing::warn!(error = %e, "merge audit failed");
        return internal_error();
    }
    if let Err(e) = tx.commit().await {
        tracing::warn!(error = %e, "merge commit failed");
        return internal_error();
    }
    Json(MergeResponse {
        survivor_uuid,
        merged_from: loser_uuids,
    })
    .into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/books/{uuid}/split",
    tag = "books",
    description = "Split `file_ids` off a book into a new book (plan section 11). Every id must name a `present` file of the source and at least one `present` file must remain on the source (missing files are never split and stay on the source). The new book copies the source metadata (title, authors, tags, identifiers, locked fields, custom field values); title stays identical (provenance via `provenance_json.split_from_uuid`, not by renaming). Requires write on *every* collection holding any file (present or missing) of the source; any invisible/nonexistent/hidden source, unknown/foreign/missing file id, or missing write rejects the whole split 422 `not_editable` (generic detail, never names the failing id) with zero writes. Per-user state rule (the exact rule): the whole `user_book_state` row (status + rating + progress) moves to the new book only when its `progress_json` names a moving file — top-level `file_id` (integer) or `file_uuid` (string); rows with no file reference, an unparsable blob, or a reference to a non-moving file stay on the source (never move ambiguous progress). Shelves do *not* move: the shelved book is the source (the book the user interacted with). Assets whose source file moves are transferred; the rest stay. The split + one outbox audit event (`book.split`) commit atomically. Idempotency: there is no idempotency key; a repeated identical request finds the files already off the source and returns the same generic 422 with zero additional writes (safe to retry — it creates no duplicate book), so clients detect a completed split by reading the new book. An empty `file_ids` list is 400.",
    params(("uuid" = String, Path, description = "Book uuid")),
    request_body = SplitRequest,
    responses(
        (status = 200, description = "Split; new book uuid returned", body = SplitResponse),
        (status = 400, description = "Empty file list", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required (or bearer token without the write scope)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Source not splittable (invisible/nonexistent/hidden, unknown/foreign/missing file, none remaining, or a collection is not writable) — whole split rejected, zero writes", body = ProblemDetails, content_type = "application/problem+json")
    )
)]
async fn split_book(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(uuid): Path<String>,
    body: Result<Json<SplitRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let ctx = match authenticated_user(&state, &headers).await {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_write_scope(&ctx) {
        return resp;
    }
    let Json(req) = match body {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "split body rejected");
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "invalid request body",
            );
        }
    };
    if req.file_ids.is_empty() {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "file_ids must contain at least 1 entry",
        );
    }
    // De-duplicate, preserving first-seen order.
    let mut seen = std::collections::HashSet::new();
    let mut file_ids: Vec<i64> = Vec::new();
    for id in req.file_ids {
        if seen.insert(id) {
            file_ids.push(id);
        }
    }
    let db = match state.db.as_ref() {
        Some(db) => db,
        None => return db_unavailable(),
    };
    let detail = match db
        .visible_book_detail(ctx.user_id, ctx.is_admin(), &uuid)
        .await
    {
        Ok(Some(d)) => d,
        Ok(None) => return not_editable_response(),
        Err(e) => {
            tracing::warn!(error = %e, "split visibility check failed");
            return internal_error();
        }
    };
    let raw = match db.get_book_by_uuid(&uuid).await {
        Ok(r) => r,
        Err(_) => return not_editable_response(),
    };
    let files = match db.list_book_files(raw.id).await {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!(error = %e, "split file list failed");
            return internal_error();
        }
    };
    let present: Vec<&lgl_storage::BookFileRow> =
        files.iter().filter(|f| f.status == "present").collect();
    for id in &file_ids {
        if !present.iter().any(|f| f.id == *id) {
            return not_editable_response();
        }
    }
    if present.len() - file_ids.len() < 1 {
        return not_editable_response();
    }
    // Write on *every* collection holding any file of the source.
    let mut affected: Vec<i64> = Vec::new();
    for f in &files {
        if !affected.contains(&f.collection_id) {
            affected.push(f.collection_id);
        }
    }
    match db
        .all_collections_writable(ctx.user_id, ctx.is_admin(), &affected)
        .await
    {
        Ok(true) => {}
        Ok(false) => return not_editable_response(),
        Err(e) => {
            tracing::warn!(error = %e, "split write check failed");
            return internal_error();
        }
    }
    let mut tx = match db.transaction().await {
        Ok(tx) => tx,
        Err(e) => {
            tracing::warn!(error = %e, "split transaction failed");
            return internal_error();
        }
    };
    let new_id = match tx.split_book(detail.id, &file_ids).await {
        Ok(id) => id,
        Err(lgl_storage::StorageError::InvalidInput(_)) => return not_editable_response(),
        Err(e) => {
            tracing::warn!(error = %e, "split failed");
            return internal_error();
        }
    };
    let new_uuid = match tx.get_book(new_id).await {
        Ok(b) => b.uuid,
        Err(e) => {
            tracing::warn!(error = %e, "split new-book read failed");
            return internal_error();
        }
    };
    let payload = serde_json::json!({
        "source_uuid": uuid,
        "new_book_uuid": new_uuid,
        "file_ids": file_ids,
        "by_user_id": ctx.user_id,
    })
    .to_string();
    if let Err(e) = tx.outbox_emit("book.split", &payload).await {
        tracing::warn!(error = %e, "split audit failed");
        return internal_error();
    }
    if let Err(e) = tx.commit().await {
        tracing::warn!(error = %e, "split commit failed");
        return internal_error();
    }
    Json(SplitResponse {
        source_uuid: uuid,
        new_book_uuid: new_uuid,
        file_ids,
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

pub(crate) async fn not_found() -> Response {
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
            get(book_detail)
                .patch(patch_book)
                .fallback(method_not_allowed),
        )
        .route(
            "/api/v1/books/bulk-edit",
            post(bulk_edit_book).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/books/merge",
            post(merge_books).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/books/{uuid}/split",
            post(split_book).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/books/missing",
            get(list_missing).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/duplicates",
            get(list_duplicates).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/search",
            get(search_books).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/shelves",
            get(list_shelves)
                .post(create_shelf)
                .fallback(method_not_allowed),
        )
        .route(
            "/api/v1/shelves/{uuid}",
            get(get_shelf)
                .delete(delete_shelf)
                .fallback(method_not_allowed),
        )
        .route(
            "/api/v1/shelves/{uuid}/books",
            post(add_shelf_book).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/shelves/{uuid}/books/batch",
            post(add_shelf_books_batch).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/shelves/{uuid}/books/{book_uuid}",
            delete(remove_shelf_book).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/books/{uuid}/files/{file_id}/download",
            get(download_book_file).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/books/{uuid}/cover",
            get(book_cover).fallback(method_not_allowed),
        )
        .route("/opds", get(opds_navigation).fallback(method_not_allowed))
        .route(
            "/opds/opensearch.xml",
            get(opds_opensearch_description).fallback(method_not_allowed),
        )
        .route(
            "/opds/collections/{uuid}",
            get(opds_collection_acquisition).fallback(method_not_allowed),
        )
        .route(
            "/api/v1/events",
            get(events_stream).fallback(method_not_allowed),
        )
        .fallback(crate::frontend::fallback)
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
    use lgl_core::CollectionMode;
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

    #[allow(clippy::too_many_arguments)]
    async fn send(
        app: Router,
        method: &str,
        uri: &str,
        cookie: Option<&str>,
        bearer: Option<&str>,
        body: Option<&str>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut b = axum::http::Request::builder().method(method).uri(uri);
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        if let Some(t) = bearer {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        if body.is_some() {
            b = b.header(header::CONTENT_TYPE, "application/json");
        }
        let body = body.map_or_else(axum::body::Body::empty, |s| {
            axum::body::Body::from(s.to_string())
        });
        let res = app.oneshot(b.body(body).unwrap()).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        (status, headers, bytes)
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

    async fn db_app(https_enforced: bool) -> (tempfile::TempDir, lgl_storage::Db, Router) {
        let dir = tempfile::tempdir().unwrap();
        let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
            .await
            .unwrap();
        let state = AppState::with_db(dir.path().to_path_buf(), db.clone(), https_enforced);
        let app = build_router(state);
        let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
        (dir, db, app)
    }

    async fn seed_user(
        db: &lgl_storage::Db,
        username: &str,
        password: &str,
        role: &str,
    ) -> lgl_storage::UserRow {
        let hash = lgl_auth::hash_password(password).unwrap();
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
        let db = lgl_storage::Db::open(&db_path).await.unwrap();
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
        let db = lgl_storage::Db::open(&dir.path().join("db.sqlite"))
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
        let db2 = lgl_storage::Db::open(&dir2.path().join("db.sqlite"))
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
            ("/api/v1/books/{uuid}", "patch"),
            ("/api/v1/books/{uuid}/files/{file_id}/download", "get"),
            ("/api/v1/books/{uuid}/cover", "get"),
            ("/api/v1/search", "get"),
            ("/api/v1/books/missing", "get"),
            ("/api/v1/duplicates", "get"),
            ("/api/v1/books/bulk-edit", "post"),
            ("/api/v1/shelves", "get"),
            ("/api/v1/shelves", "post"),
            ("/api/v1/shelves/{uuid}", "get"),
            ("/api/v1/shelves/{uuid}", "delete"),
            ("/api/v1/shelves/{uuid}/books", "post"),
            ("/api/v1/shelves/{uuid}/books/{book_uuid}", "delete"),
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
        // Unknown non-/api/* GET paths serve the SPA (index.html);
        // API 404s stay problem+json (see frontend::fallback).
        let (status, headers, body) = get(app, "/api/nope").await;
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
            set_cookie.starts_with("lgl_session="),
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
                get_with_cookie(app.clone(), uri, Some("lgl_session=deadbeefdeadbeef")).await;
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
        let secret = lgl_auth::mint_session_secret();
        db.create_session(
            &lgl_auth::hash_session_secret(&secret),
            &lgl_auth::session_prefix(&secret),
            user.id,
            "2000-01-01",
            "2099-01-01",
            None,
        )
        .await
        .unwrap();
        let cookie = format!("lgl_session={secret}");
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

    async fn library_fixture() -> (tempfile::TempDir, lgl_storage::Db, Router) {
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
    async fn book_file_name_is_first_visible_basename_on_list_search_and_shelf() {
        // Helper: basename only (never a path), empty/none -> None.
        assert_eq!(
            book_file_name(Some("deep/nested/no-metadata.epub")),
            Some("no-metadata.epub".to_string())
        );
        assert_eq!(
            book_file_name(Some("plain.epub")),
            Some("plain.epub".to_string())
        );
        assert_eq!(book_file_name(None), None);
        assert_eq!(book_file_name(Some("")), None);

        let (_dir, db, app) = db_app(true).await;
        let alice = seed_user(&db, "alice", "alice-password-123", "user").await;
        let bob = seed_user(&db, "bob", "bob-password-123", "user").await;
        seed_user(&db, "admin", "admin-password-123", "admin").await;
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
        // Metadata-less book (empty title) in a nested path: the
        // fallback must be the basename, never the path.
        let nometa = db
            .insert_book("", "", None, None, None, None, None)
            .await
            .unwrap();
        db.insert_file(
            nometa.id,
            alice_coll.id,
            "deep/nested/no-metadata.epub",
            "deep/nested/no-metadata.epub",
            "epub",
            1,
            1,
            "fp-nometa",
            None,
        )
        .await
        .unwrap();
        // Shared book: one file per private collection. Filter-before-
        // lookup means each user must get their own file, not the
        // global first one.
        let both = db
            .insert_book("Both Worlds", "both worlds", None, None, None, None, None)
            .await
            .unwrap();
        db.insert_file(
            both.id,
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
            both.id,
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
        let alice_zebra = db
            .insert_book("Zebra Tale", "zebra tale", None, None, None, None, None)
            .await
            .unwrap();
        db.insert_file(
            alice_zebra.id,
            alice_coll.id,
            "zebra-tale.epub",
            "zebra-tale.epub",
            "epub",
            1,
            1,
            "fp-zt",
            None,
        )
        .await
        .unwrap();
        let bob_zebra = db
            .insert_book("Bob Zebra", "bob zebra", None, None, None, None, None)
            .await
            .unwrap();
        db.insert_file(
            bob_zebra.id,
            bob_coll.id,
            "bob-zebra.epub",
            "bob-zebra.epub",
            "epub",
            1,
            1,
            "fp-bz2",
            None,
        )
        .await
        .unwrap();

        let (ah, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
        let alice_cookie = cookie_from(&ah);
        let (bh, _) = login_ok(app.clone(), "bob", "bob-password-123").await;
        let bob_cookie = cookie_from(&bh);

        async fn list_files(
            app: Router,
            cookie: &str,
        ) -> std::collections::BTreeMap<String, String> {
            let (s, _, body) = get_with_cookie(app, "/api/v1/books", Some(cookie)).await;
            assert_eq!(s, StatusCode::OK);
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let mut map = std::collections::BTreeMap::new();
            for item in v["items"].as_array().unwrap() {
                assert!(item.get("file_name").is_some(), "file_name present: {item}");
                let file_name = item["file_name"].as_str().unwrap();
                assert!(
                    !file_name.contains('/'),
                    "file_name is a basename, never a path: {file_name}"
                );
                map.insert(
                    item["title"].as_str().unwrap().to_string(),
                    file_name.to_string(),
                );
            }
            map
        }

        let alice_files = list_files(app.clone(), &alice_cookie).await;
        assert_eq!(
            alice_files.get("").map(String::as_str),
            Some("no-metadata.epub"),
            "metadata-less book falls back to the basename: {alice_files:?}"
        );
        assert_eq!(
            alice_files.get("Both Worlds").map(String::as_str),
            Some("both-a.epub"),
            "alice gets her own file of the shared book: {alice_files:?}"
        );
        assert_eq!(
            alice_files.get("Zebra Tale").map(String::as_str),
            Some("zebra-tale.epub"),
            "{alice_files:?}"
        );
        let bob_files = list_files(app.clone(), &bob_cookie).await;
        assert_eq!(
            bob_files.get("Both Worlds").map(String::as_str),
            Some("both-b.epub"),
            "bob gets his own file, not the global first: {bob_files:?}"
        );
        assert_eq!(
            bob_files.get("Bob Zebra").map(String::as_str),
            Some("bob-zebra.epub"),
            "{bob_files:?}"
        );
        assert_eq!(bob_files.len(), 2, "bob sees only his books: {bob_files:?}");
        for leaked in ["both-a.epub", "no-metadata.epub", "zebra-tale.epub"] {
            assert!(
                !bob_files.values().any(|f| f == leaked),
                "invisible file {leaked} must never leak via file_name: {bob_files:?}"
            );
        }
        // Admin sees every book; the shared book's first file (by id)
        // is the alice one, inserted first.
        let (admin_h, _) = login_ok(app.clone(), "admin", "admin-password-123").await;
        let admin_cookie = cookie_from(&admin_h);
        let (s, _, body) = get_with_cookie(app.clone(), "/api/v1/books", Some(&admin_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let admin_both = v["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["title"] == "Both Worlds")
            .unwrap();
        assert_eq!(admin_both["file_name"], "both-a.epub", "admin: {v}");

        // Search carries the same filtered fallback.
        for (cookie, expected) in [
            (&alice_cookie, "zebra-tale.epub"),
            (&bob_cookie, "bob-zebra.epub"),
        ] {
            let (s, _, body) =
                get_with_cookie(app.clone(), "/api/v1/search?q=Zebra", Some(cookie)).await;
            assert_eq!(s, StatusCode::OK);
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(v["total"], 1, "search post-filter: {v}");
            assert_eq!(
                v["items"][0]["file_name"], expected,
                "search file_name: {v}"
            );
            assert!(
                !v["items"][0]["file_name"].as_str().unwrap().contains('/'),
                "search file_name is a basename: {v}"
            );
        }

        // Shelf detail carries the same filtered fallback.
        let body = serde_json::json!({"name": "Nometa Shelf"}).to_string();
        let (s, _, body) = send(
            app.clone(),
            "POST",
            "/api/v1/shelves",
            Some(&alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);
        let shelf: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let shelf_uuid = shelf["uuid"].as_str().unwrap().to_string();
        for book_uuid in [nometa.uuid.as_str(), both.uuid.as_str()] {
            let body = serde_json::json!({"book_uuid": book_uuid}).to_string();
            let (s, _, _) = send(
                app.clone(),
                "POST",
                &format!("/api/v1/shelves/{shelf_uuid}/books"),
                Some(&alice_cookie),
                None,
                Some(&body),
            )
            .await;
            assert_eq!(s, StatusCode::NO_CONTENT);
        }
        let (s, _, body) = get_with_cookie(
            app.clone(),
            &format!("/api/v1/shelves/{shelf_uuid}"),
            Some(&alice_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["book_count"], 2, "shelf: {v}");
        assert_eq!(v["books"][0]["title"], "", "shelf order: {v}");
        assert_eq!(
            v["books"][0]["file_name"], "no-metadata.epub",
            "metadata-less shelf item falls back to the basename: {v}"
        );
        assert_eq!(v["books"][1]["file_name"], "both-a.epub", "shelf: {v}");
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
        db: lgl_storage::Db,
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
            db: &lgl_storage::Db,
            title: &str,
            coll_id: i64,
            rel: &str,
            format: &str,
            bytes: &[u8],
            root: &std::path::Path,
            write_disk: bool,
        ) -> (lgl_storage::BookRow, lgl_storage::BookFileRow) {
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
        db: &lgl_storage::Db,
        user_id: i64,
        scopes: &str,
        expires_at: Option<&str>,
    ) -> (lgl_storage::TokenRow, String) {
        let (presented, prefix, token_hash) = lgl_auth::mint_token();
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
        let garbage = format!("lgl_{}", "0".repeat(64));

        // Reference: the cookie failure shape.
        let (s0, _, ref_body) = get_with_cookie(
            fx.app.clone(),
            "/api/v1/auth/me",
            Some("lgl_session=deadbeef"),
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
            Some(&format!("lgl_{}", "0".repeat(64))),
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

    // ---- rest of the section 7 matrix: search, shelves, missing,
    // ---- duplicates, metadata edit + bulk edit ----

    struct MatrixFixture {
        _dir: tempfile::TempDir,
        db: lgl_storage::Db,
        app: Router,
        alice_cookie: String,
        bob_cookie: String,
        alice_zebra_uuid: String,
        alice_second_uuid: String,
        alice_second_id: i64,
        bob_zebra_uuid: String,
        bob_zebra_id: i64,
        alice_coll_id: i64,
    }

    async fn matrix_fixture() -> MatrixFixture {
        let (dir, db, app) = db_app(true).await;
        let alice = seed_user(&db, "alice", "alice-password-123", "user").await;
        let bob = seed_user(&db, "bob", "bob-password-123", "user").await;
        seed_user(&db, "admin", "admin-password-123", "admin").await;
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
        // Alice may write her collection; bob only reads his.
        db.grant_access(alice_coll.id, alice.id, "write", Some("test"))
            .await
            .unwrap();
        db.grant_access(bob_coll.id, bob.id, "read", Some("test"))
            .await
            .unwrap();
        let zed = db.ensure_author("Zed Author").await.unwrap();

        async fn add(
            db: &lgl_storage::Db,
            title: &str,
            coll_id: i64,
            author_id: Option<i64>,
            fingerprint: &str,
            hash: Option<&str>,
        ) -> (lgl_storage::BookRow, lgl_storage::BookFileRow) {
            let book = db
                .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
                .await
                .unwrap();
            if let Some(a) = author_id {
                db.link_author(book.id, a, 0).await.unwrap();
            }
            let raw = format!("{}.epub", book.uuid);
            let file = db
                .insert_file(
                    book.id,
                    coll_id,
                    &raw,
                    &raw,
                    "epub",
                    10,
                    1,
                    fingerprint,
                    hash,
                )
                .await
                .unwrap();
            (book, file)
        }

        let (alice_zebra, _f) = add(
            &db,
            "Alice Zebra",
            alice_coll.id,
            Some(zed),
            "fp-az",
            Some("hash-az"),
        )
        .await;
        let (alice_second, _f) = add(
            &db,
            "Alice Second",
            alice_coll.id,
            Some(zed),
            "fp-as",
            Some("hash-as"),
        )
        .await;
        let (bob_zebra, _f) = add(
            &db,
            "Bob Zebra",
            bob_coll.id,
            Some(zed),
            "fp-bz",
            Some("hash-bz"),
        )
        .await;
        // Missing files (sole file of each book).
        let (alice_missing, f) =
            add(&db, "Alice Missing", alice_coll.id, None, "fp-am", None).await;
        let _ = alice_missing;
        db.mark_missing(&[f.id]).await.unwrap();
        let (bob_missing, f) = add(&db, "Bob Missing", bob_coll.id, None, "fp-bm", None).await;
        let _ = bob_missing;
        db.mark_missing(&[f.id]).await.unwrap();
        // Duplicate groups wholly inside one collection each.
        add(
            &db,
            "Alice Dup One",
            alice_coll.id,
            None,
            "fp-ad1",
            Some("hash-alice-dup"),
        )
        .await;
        add(
            &db,
            "Alice Dup Two",
            alice_coll.id,
            None,
            "fp-ad2",
            Some("hash-alice-dup"),
        )
        .await;
        add(
            &db,
            "Bob Dup One",
            bob_coll.id,
            None,
            "fp-bd1",
            Some("hash-bob-dup"),
        )
        .await;
        add(
            &db,
            "Bob Dup Two",
            bob_coll.id,
            None,
            "fp-bd2",
            Some("hash-bob-dup"),
        )
        .await;
        // A cross-collection duplicate pair: neither side may see it.
        add(
            &db,
            "Alice Cross",
            alice_coll.id,
            None,
            "fp-ac",
            Some("hash-cross-dup"),
        )
        .await;
        add(
            &db,
            "Bob Cross",
            bob_coll.id,
            None,
            "fp-bc",
            Some("hash-cross-dup"),
        )
        .await;

        let (ah, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
        let alice_cookie = cookie_from(&ah);
        let (bh, _) = login_ok(app.clone(), "bob", "bob-password-123").await;
        let bob_cookie = cookie_from(&bh);
        MatrixFixture {
            _dir: dir,
            db,
            app,
            alice_cookie,
            bob_cookie,
            alice_zebra_uuid: alice_zebra.uuid,
            alice_second_uuid: alice_second.uuid,
            alice_second_id: alice_second.id,
            bob_zebra_uuid: bob_zebra.uuid,
            bob_zebra_id: bob_zebra.id,
            alice_coll_id: alice_coll.id,
        }
    }

    async fn detail_json(app: Router, uuid: &str, cookie: &str) -> serde_json::Value {
        let (s, _, body) =
            get_with_cookie(app, &format!("/api/v1/books/{uuid}"), Some(cookie)).await;
        assert_eq!(s, StatusCode::OK);
        serde_json::from_slice(&body).unwrap()
    }

    #[tokio::test]
    async fn search_totals_and_facets_hide_inaccessible_books() {
        let fx = matrix_fixture().await;
        // Unauthenticated + missing/empty q are 400/401, never 200.
        let (s, _, _) = get_with_cookie(fx.app.clone(), "/api/v1/search?q=Zebra", None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        for uri in [
            "/api/v1/search",
            "/api/v1/search?q=",
            "/api/v1/search?q=%20%20",
        ] {
            let (s, h, b) = get_with_cookie(fx.app.clone(), uri, Some(&fx.alice_cookie)).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}");
            assert_eq!(
                h.get("content-type").and_then(|v| v.to_str().ok()),
                Some("application/problem+json")
            );
            let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
            assert_eq!(v["title"], "invalid_input");
            assert_eq!(v["status"], 400);
        }
        // Each user matches exactly their own Zebra book; the shared
        // author facet counts 1 for each (never 3 globally).
        for (cookie, title) in [
            (&fx.alice_cookie, "Alice Zebra"),
            (&fx.bob_cookie, "Bob Zebra"),
        ] {
            let (s, _, body) =
                get_with_cookie(fx.app.clone(), "/api/v1/search?q=Zebra", Some(cookie)).await;
            assert_eq!(s, StatusCode::OK);
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(v["total"], 1, "post-filter total: {v}");
            assert_eq!(v["items"].as_array().unwrap().len(), 1);
            assert_eq!(v["items"][0]["title"], title);
            assert_eq!(v["facets"]["authors"][0]["name"], "Zed Author");
            assert_eq!(v["facets"]["authors"][0]["count"], 1);
            assert_eq!(v["facets"]["formats"][0]["name"], "epub");
            assert_eq!(v["facets"]["formats"][0]["count"], 1);
        }
        // Hidden books drop out of search entirely.
        fx.db.set_book_hidden(fx.bob_zebra_id, true).await.unwrap();
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            "/api/v1/search?q=Zebra",
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["total"], 0);
        assert!(v["items"].as_array().unwrap().is_empty());
        assert!(v["facets"]["authors"].as_array().unwrap().is_empty());
        fx.db.set_book_hidden(fx.bob_zebra_id, false).await.unwrap();
        // Add a book in alice's collection: alice's totals + facet
        // counts shift, bob's do not.
        let zed = fx.db.ensure_author("Zed Author").await.unwrap();
        let extra = fx
            .db
            .insert_book("Zebra Nights", "zebra nights", None, None, None, None, None)
            .await
            .unwrap();
        fx.db.link_author(extra.id, zed, 0).await.unwrap();
        let raw = format!("{}.epub", extra.uuid);
        fx.db
            .insert_file(
                extra.id,
                fx.alice_coll_id,
                &raw,
                &raw,
                "epub",
                10,
                1,
                "fp-zn",
                None,
            )
            .await
            .unwrap();
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            "/api/v1/search?q=Zebra",
            Some(&fx.alice_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["total"], 2, "alice gains the new book: {v}");
        assert_eq!(v["facets"]["authors"][0]["count"], 2);
        // Pagination over the post-filter set.
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            "/api/v1/search?q=Zebra&limit=1&offset=1",
            Some(&fx.alice_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["total"], 2);
        assert_eq!(v["items"].as_array().unwrap().len(), 1);
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            "/api/v1/search?q=Zebra",
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["total"], 1, "bob is unaffected by alice's book: {v}");
        assert_eq!(v["facets"]["authors"][0]["count"], 1);
    }

    #[tokio::test]
    async fn shelf_isolation_between_users() {
        let fx = matrix_fixture().await;
        // Unauthenticated is 401.
        let (s, _, _) = get_with_cookie(fx.app.clone(), "/api/v1/shelves", None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        // Invalid names are 400.
        for name in ["", "   "] {
            let body = serde_json::json!({"name": name}).to_string();
            let (s, _, b) = send(
                fx.app.clone(),
                "POST",
                "/api/v1/shelves",
                Some(&fx.alice_cookie),
                None,
                Some(&body),
            )
            .await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{name:?}");
            let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
            assert_eq!(v["title"], "invalid_input");
        }
        // Alice creates a shelf; bob's list stays empty.
        let body = serde_json::json!({"name": "Favorites"}).to_string();
        let (s, _, body) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/shelves",
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);
        let shelf: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let shelf_uuid = shelf["uuid"].as_str().unwrap().to_string();
        assert_eq!(shelf["name"], "Favorites");
        assert_eq!(shelf["book_count"], 0);
        let (s, _, body) =
            get_with_cookie(fx.app.clone(), "/api/v1/shelves", Some(&fx.bob_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(v.as_array().unwrap().is_empty(), "bob sees no shelves: {v}");
        let (s, _, body) =
            get_with_cookie(fx.app.clone(), "/api/v1/shelves", Some(&fx.alice_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 1);

        // Bob cannot read alice's shelf: identical to a nonexistent uuid.
        let (_, _, ref_404) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/shelves/{NONEXISTENT_UUID}"),
            Some(&fx.bob_cookie),
        )
        .await;
        let (s, _, b) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/shelves/{shelf_uuid}"),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_eq!(b, ref_404, "foreign shelf read must be the plain 404");
        // Owner reads it, empty.
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/shelves/{shelf_uuid}"),
            Some(&fx.alice_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["book_count"], 0);
        assert!(v["books"].as_array().unwrap().is_empty());

        // Add: alice adds her own book; bob cannot add to alice's shelf
        // (identical 404), nor add alice's invisible book to his own shelf.
        let body = serde_json::json!({"book_uuid": fx.alice_zebra_uuid}).to_string();
        let (s, _, _) = send(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/shelves/{shelf_uuid}/books"),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        // Idempotent re-add.
        let (s, _, _) = send(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/shelves/{shelf_uuid}/books"),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let (s, _, _) = send(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/shelves/{shelf_uuid}/books"),
            Some(&fx.bob_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "bob cannot add to alice's shelf");
        // Bob's own shelf + alice's book: identical 404 (book invisible).
        let body_bob = serde_json::json!({"name": "Bob Shelf"}).to_string();
        let (s, _, body) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/shelves",
            Some(&fx.bob_cookie),
            None,
            Some(&body_bob),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);
        let bob_shelf: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let bob_shelf_uuid = bob_shelf["uuid"].as_str().unwrap().to_string();
        let body = serde_json::json!({"book_uuid": fx.alice_zebra_uuid}).to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/shelves/{bob_shelf_uuid}/books"),
            Some(&fx.bob_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_eq!(b, ref_404, "invisible book add must be the plain 404");
        // Owner detail now shows the book, count 1.
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/shelves/{shelf_uuid}"),
            Some(&fx.alice_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["book_count"], 1);
        assert_eq!(v["books"][0]["uuid"], fx.alice_zebra_uuid);

        // Remove: bob cannot remove from alice's shelf (404); alice
        // removes (204, owner detail empty again); removal is idempotent.
        let (s, _, _) = send(
            fx.app.clone(),
            "DELETE",
            &format!("/api/v1/shelves/{shelf_uuid}/books/{}", fx.alice_zebra_uuid),
            Some(&fx.bob_cookie),
            None,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, _, _) = send(
            fx.app.clone(),
            "DELETE",
            &format!("/api/v1/shelves/{shelf_uuid}/books/{}", fx.alice_zebra_uuid),
            Some(&fx.alice_cookie),
            None,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let (s, _, _) = send(
            fx.app.clone(),
            "DELETE",
            &format!("/api/v1/shelves/{shelf_uuid}/books/{}", fx.alice_zebra_uuid),
            Some(&fx.alice_cookie),
            None,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::NO_CONTENT, "remove is idempotent");
        // Delete shelf: bob 404, alice 204, then owner read is 404.
        let (s, _, _) = send(
            fx.app.clone(),
            "DELETE",
            &format!("/api/v1/shelves/{shelf_uuid}"),
            Some(&fx.bob_cookie),
            None,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, _, _) = send(
            fx.app.clone(),
            "DELETE",
            &format!("/api/v1/shelves/{shelf_uuid}"),
            Some(&fx.alice_cookie),
            None,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let (s, _, _) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/shelves/{shelf_uuid}"),
            Some(&fx.alice_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn missing_and_duplicates_are_filtered() {
        let fx = matrix_fixture().await;
        // Missing: each user sees only their own missing file.
        for (cookie, title) in [
            (&fx.alice_cookie, "Alice Missing"),
            (&fx.bob_cookie, "Bob Missing"),
        ] {
            let (s, _, body) =
                get_with_cookie(fx.app.clone(), "/api/v1/books/missing", Some(cookie)).await;
            assert_eq!(s, StatusCode::OK);
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(v["total"], 1, "missing total: {v}");
            assert_eq!(v["items"][0]["title"], title);
            assert!(
                v["items"][0]["filename"]
                    .as_str()
                    .unwrap()
                    .ends_with(".epub")
            );
        }
        // Duplicates: each user sees only their wholly-owned group; the
        // cross-collection pair is hidden from both; admin sees all 3.
        for cookie in [&fx.alice_cookie, &fx.bob_cookie] {
            let (s, _, body) =
                get_with_cookie(fx.app.clone(), "/api/v1/duplicates", Some(cookie)).await;
            assert_eq!(s, StatusCode::OK);
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(v["total"], 1, "duplicate groups: {v}");
            assert_eq!(v["groups"].as_array().unwrap().len(), 1);
            assert_eq!(v["groups"][0]["file_count"], 2);
            assert_eq!(v["groups"][0]["book_count"], 2);
        }
        let (s, _, body) =
            get_with_cookie(fx.app.clone(), "/api/v1/duplicates", Some(&fx.alice_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["groups"][0]["content_hash"], "hash-alice-dup");
        let (s, _, body) =
            get_with_cookie(fx.app.clone(), "/api/v1/duplicates", Some(&fx.bob_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["groups"][0]["content_hash"], "hash-bob-dup");
        let (ah, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
        let admin_cookie = cookie_from(&ah);
        let (s, _, body) =
            get_with_cookie(fx.app.clone(), "/api/v1/duplicates", Some(&admin_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["total"], 3, "admin sees all groups incl. cross: {v}");
        let (s, _, body) =
            get_with_cookie(fx.app.clone(), "/api/v1/books/missing", Some(&admin_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["total"], 2);
        // Unauthenticated is 401 on both.
        for uri in ["/api/v1/books/missing", "/api/v1/duplicates"] {
            let (s, _, _) = get_with_cookie(fx.app.clone(), uri, None).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED, "{uri}");
        }
    }

    #[tokio::test]
    async fn single_edit_locked_readonly_and_invisible() {
        let fx = matrix_fixture().await;
        // Happy path: title edit recomputes title_sort.
        let body =
            serde_json::json!({"title": "The Alice Zebra Revised", "language": "de"}).to_string();
        let (s, _, body) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{}", fx.alice_zebra_uuid),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["title"], "The Alice Zebra Revised");
        assert_eq!(v["title_sort"], "alice zebra revised, the");
        assert_eq!(v["language"], "de");
        assert_eq!(v["files"].as_array().unwrap().len(), 1);
        let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
        assert_eq!(v["title"], "The Alice Zebra Revised");
        // Outbox audit event landed.
        let pending = fx.db.outbox_claim(10, 60, "audit-check").await.unwrap();
        assert!(
            pending.iter().any(|r| r.topic == "book.metadata_edited"),
            "edit must be audited via the outbox: {pending:?}"
        );
        // Relation edits: full replacement of authors/tags/identifiers.
        let body = serde_json::json!({
            "authors": ["Alice Author", "Zed Author"],
            "tags": ["zebra", "safari"],
            "identifiers": {"isbn": "978-0000000001", "lccn": "abc-1"}
        })
        .to_string();
        let (s, _, body) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{}", fx.alice_zebra_uuid),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["authors"], "Alice Author, Zed Author");
        assert_eq!(v["tags"], serde_json::json!(["safari", "zebra"]));
        assert_eq!(v["identifiers"]["isbn"], "978-0000000001");
        assert_eq!(v["identifiers"]["lccn"], "abc-1");
        assert_eq!(v["identifiers"].as_object().unwrap().len(), 2);
        let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
        assert_eq!(v["authors"], "Alice Author, Zed Author");
        assert_eq!(v["tags"], serde_json::json!(["safari", "zebra"]));
        assert_eq!(v["identifiers"]["isbn"], "978-0000000001");
        // Scalar patch preserves relations (absent = unchanged).
        let body = serde_json::json!({"language": "it"}).to_string();
        let (s, _, body) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{}", fx.alice_zebra_uuid),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["tags"], serde_json::json!(["safari", "zebra"]));
        assert_eq!(v["identifiers"]["isbn"], "978-0000000001");
        // Empty list/map clears relations.
        let body = serde_json::json!({"authors": [], "tags": [], "identifiers": {}}).to_string();
        let (s, _, body) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{}", fx.alice_zebra_uuid),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(v["authors"].is_null(), "cleared authors: {v}");
        assert_eq!(v["tags"], serde_json::json!([]));
        assert_eq!(v["identifiers"], serde_json::json!({}));
        // Locked relations reject 422 (Calibre aliases mirror the importer).
        sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
            .bind(r#"["authors"]"#)
            .bind(fx.alice_second_id)
            .execute(fx.db.pool())
            .await
            .unwrap();
        let body = serde_json::json!({"authors": ["New Author"]}).to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{}", fx.alice_second_uuid),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "locked_field");
        // `isbn` lock covers an identifiers edit carrying that scheme.
        sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
            .bind(r#"["isbn"]"#)
            .bind(fx.alice_second_id)
            .execute(fx.db.pool())
            .await
            .unwrap();
        let body = serde_json::json!({"identifiers": {"isbn": "978-2"}}).to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{}", fx.alice_second_uuid),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "locked_field");
        // Invalid patches are 400: empty title, empty patch, unknown field,
        // wrong-typed relation, empty relation entry.
        for body in [
            serde_json::json!({"title": "  "}).to_string(),
            serde_json::json!({}).to_string(),
            serde_json::json!({"bogus_field": "X"}).to_string(),
            serde_json::json!({"authors": "X"}).to_string(),
            serde_json::json!({"authors": ["  "]}).to_string(),
            serde_json::json!({"tags": ["ok", ""]}).to_string(),
            serde_json::json!({"identifiers": {"isbn": "  "}}).to_string(),
            serde_json::json!({"identifiers": {"": "x"}}).to_string(),
        ] {
            let (s, _, b) = send(
                fx.app.clone(),
                "PATCH",
                &format!("/api/v1/books/{}", fx.alice_zebra_uuid),
                Some(&fx.alice_cookie),
                None,
                Some(&body),
            )
            .await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
            let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
            assert_eq!(v["title"], "invalid_input");
        }
        // Locked title: 422 locked_field, value unchanged.
        sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
            .bind(r#"["title"]"#)
            .bind(fx.alice_second_id)
            .execute(fx.db.pool())
            .await
            .unwrap();
        let body = serde_json::json!({"title": "New Title"}).to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{}", fx.alice_second_uuid),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "locked_field");
        assert_eq!(v["status"], 422);
        let v = detail_json(fx.app.clone(), &fx.alice_second_uuid, &fx.alice_cookie).await;
        assert_eq!(v["title"], "Alice Second", "locked title unchanged");
        // An unlocked field on the same book still edits.
        let body = serde_json::json!({"language": "fr"}).to_string();
        let (s, _, _) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{}", fx.alice_second_uuid),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        // Invisible book PATCH is the identical 404 as a nonexistent uuid.
        let body = serde_json::json!({"title": "Stolen"}).to_string();
        let (s1, _, b1) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{}", fx.alice_zebra_uuid),
            Some(&fx.bob_cookie),
            None,
            Some(&body),
        )
        .await;
        let (s2, _, b2) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{NONEXISTENT_UUID}"),
            Some(&fx.bob_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s1, StatusCode::NOT_FOUND);
        assert_eq!(s2, StatusCode::NOT_FOUND);
        assert_eq!(b1, b2, "invisible and nonexistent PATCH must be identical");
        // Visible but read-only is 403.
        let body = serde_json::json!({"title": "Bob Edit"}).to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{}", fx.bob_zebra_uuid),
            Some(&fx.bob_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "forbidden");
        // Bearer tokens: read-only scope is the identical 401, read+write works.
        let alice = fx.db.get_user_by_name("alice").await.unwrap();
        let (_r, read_token) = seed_token(&fx.db, alice.id, r#"["read"]"#, None).await;
        let (_r, rw_token) = seed_token(&fx.db, alice.id, r#"["read","write"]"#, None).await;
        let body = serde_json::json!({"language": "it"}).to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{}", fx.alice_zebra_uuid),
            None,
            Some(&read_token),
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "unauthenticated");
        let (s, _, body) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{}", fx.alice_zebra_uuid),
            None,
            Some(&rw_token),
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["language"], "it");
    }

    #[tokio::test]
    async fn bulk_edit_is_all_or_nothing() {
        let fx = matrix_fixture().await;
        // Happy batch: both alice books updated.
        let body = serde_json::json!({
            "uuids": [fx.alice_zebra_uuid, fx.alice_second_uuid],
            "patch": {"language": "fr"}
        })
        .to_string();
        let (s, _, body) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/bulk-edit",
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["updated"], 2);
        for uuid in [&fx.alice_zebra_uuid, &fx.alice_second_uuid] {
            let v = detail_json(fx.app.clone(), uuid, &fx.alice_cookie).await;
            assert_eq!(v["language"], "fr");
        }
        // One bad uuid (bob's invisible-to-alice book) rejects the whole
        // batch: the good book is untouched (asserted via re-read).
        let body = serde_json::json!({
            "uuids": [fx.alice_zebra_uuid, fx.bob_zebra_uuid],
            "patch": {"language": "de"}
        })
        .to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/bulk-edit",
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "not_editable");
        let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
        assert_eq!(v["language"], "fr", "failed batch must not partially write");
        let v = detail_json(fx.app.clone(), &fx.bob_zebra_uuid, &fx.bob_cookie).await;
        assert!(v["language"].is_null(), "bob's book untouched");
        // Relation bulk happy path: writers re-read via detail.
        let body = serde_json::json!({
            "uuids": [fx.alice_zebra_uuid, fx.alice_second_uuid],
            "patch": {"tags": ["bulk-tag"], "identifiers": {"uuid": "bulk-id"}}
        })
        .to_string();
        let (s, _, body) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/bulk-edit",
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["updated"], 2);
        for uuid in [&fx.alice_zebra_uuid, &fx.alice_second_uuid] {
            let v = detail_json(fx.app.clone(), uuid, &fx.alice_cookie).await;
            assert_eq!(v["tags"], serde_json::json!(["bulk-tag"]));
            assert_eq!(v["identifiers"]["uuid"], "bulk-id");
        }
        // Relation bulk is all-or-nothing too (good book untouched).
        let body = serde_json::json!({
            "uuids": [fx.alice_zebra_uuid, fx.bob_zebra_uuid],
            "patch": {"tags": ["should-not-land"]}
        })
        .to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/bulk-edit",
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "not_editable");
        let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
        assert_eq!(
            v["tags"],
            serde_json::json!(["bulk-tag"]),
            "failed relation batch wrote nothing"
        );
        // A nonexistent uuid is the same generic 422 (no oracle).
        let body = serde_json::json!({
            "uuids": [fx.alice_zebra_uuid, NONEXISTENT_UUID],
            "patch": {"language": "de"}
        })
        .to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/bulk-edit",
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&b).unwrap()["title"],
            "not_editable"
        );
        // Locked field anywhere rejects the whole batch, zero writes.
        sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
            .bind(r#"["title"]"#)
            .bind(fx.alice_second_id)
            .execute(fx.db.pool())
            .await
            .unwrap();
        let body = serde_json::json!({
            "uuids": [fx.alice_zebra_uuid, fx.alice_second_uuid],
            "patch": {"title": "Bulk Title"}
        })
        .to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/bulk-edit",
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&b).unwrap()["title"],
            "locked_field"
        );
        let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
        assert_eq!(v["title"], "Alice Zebra", "locked batch wrote nothing");
        // A locked relation on any book rejects the whole batch too.
        sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
            .bind(r#"["tags"]"#)
            .bind(fx.alice_second_id)
            .execute(fx.db.pool())
            .await
            .unwrap();
        let body = serde_json::json!({
            "uuids": [fx.alice_zebra_uuid, fx.alice_second_uuid],
            "patch": {"tags": ["locked-tag"]}
        })
        .to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/bulk-edit",
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&b).unwrap()["title"],
            "locked_field"
        );
        let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
        assert_eq!(
            v["tags"],
            serde_json::json!(["bulk-tag"]),
            "locked relation batch wrote nothing"
        );
        // Size limits: empty and 101 are 400.
        for uuids in [
            serde_json::json!([]),
            serde_json::json!(vec![NONEXISTENT_UUID; 101]),
        ] {
            let body = serde_json::json!({"uuids": uuids, "patch": {"language": "de"}}).to_string();
            let (s, _, b) = send(
                fx.app.clone(),
                "POST",
                "/api/v1/books/bulk-edit",
                Some(&fx.alice_cookie),
                None,
                Some(&body),
            )
            .await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&b).unwrap()["title"],
                "invalid_input"
            );
        }
        // Unauthenticated is 401.
        let body = serde_json::json!({
            "uuids": [fx.alice_zebra_uuid],
            "patch": {"language": "de"}
        })
        .to_string();
        let (s, _, _) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/bulk-edit",
            None,
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    // ---- OPDS 1.2 + SSE realtime (same SQL policy) ----

    async fn get_with_raw_auth(
        app: Router,
        uri: &str,
        cookie: Option<&str>,
        authorization: Option<&str>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut b = axum::http::Request::builder().uri(uri);
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        if let Some(a) = authorization {
            b = b.header(header::AUTHORIZATION, a);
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

    async fn get_with_basic(
        app: Router,
        uri: &str,
        username: &str,
        password: &str,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        use base64::Engine as _;
        let encoded =
            base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
        get_with_raw_auth(app, uri, None, Some(&format!("Basic {encoded}"))).await
    }

    async fn collection_uuid_via_api(app: Router, cookie: &str) -> String {
        let (s, _, body) = get_with_cookie(app, "/api/v1/collections", Some(cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
        cols.as_array().unwrap()[0]["uuid"]
            .as_str()
            .unwrap()
            .to_string()
    }

    async fn outbox_max(db: &lgl_storage::Db) -> i64 {
        sqlx::query_scalar::<_, i64>("SELECT COALESCE(MAX(id), 0) FROM outbox")
            .fetch_one(db.pool())
            .await
            .unwrap()
    }

    async fn read_sse(
        app: Router,
        cookie: Option<&str>,
        last_event_id: Option<i64>,
        wait: std::time::Duration,
    ) -> (StatusCode, HeaderMap, String) {
        use http_body_util::BodyExt as _;
        let mut b = axum::http::Request::builder().uri("/api/v1/events");
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        if let Some(id) = last_event_id {
            b = b.header("last-event-id", id.to_string());
        }
        let res = app
            .oneshot(b.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let mut body = res.into_body();
        let mut bytes = Vec::new();
        let deadline = std::time::Instant::now() + wait;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, body.frame()).await {
                Ok(Some(Ok(frame))) => {
                    if let Ok(data) = frame.into_data() {
                        bytes.extend_from_slice(&data);
                    }
                }
                Ok(Some(Err(_))) | Ok(None) => break,
                Err(_) => break,
            }
        }
        (
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        )
    }

    #[tokio::test]
    async fn opds_navigation_filtered_per_user() {
        let fx = file_fixture().await;
        // Unauthenticated is 401 `problem+json` with a Basic challenge.
        let (s, h, b) = get_with_cookie(fx.app.clone(), "/opds", None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        let www = h
            .get(header::WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(www.contains("Basic"), "WWW-Authenticate: {www}");
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "unauthenticated");

        let alice_coll = collection_uuid_via_api(fx.app.clone(), &fx.alice_cookie).await;
        let bob_coll = collection_uuid_via_api(fx.app.clone(), &fx.bob_cookie).await;

        let (s, h, body) = get_with_cookie(fx.app.clone(), "/opds", Some(&fx.alice_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/atom+xml; charset=utf-8")
        );
        let text = String::from_utf8_lossy(&body).into_owned();
        assert!(text.contains("alice-priv"), "alice nav: {text}");
        assert!(!text.contains("bob-priv"), "bob must not leak: {text}");
        assert!(text.contains(&format!("/opds/collections/{alice_coll}")));
        assert!(text.contains("/opds/opensearch.xml"), "search link: {text}");
        assert_security_headers(&h);

        let (s, _, body) = get_with_cookie(fx.app.clone(), "/opds", Some(&fx.bob_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let text = String::from_utf8_lossy(&body).into_owned();
        assert!(text.contains("bob-priv"), "bob nav: {text}");
        assert!(!text.contains("alice-priv"), "alice must not leak: {text}");
        assert!(text.contains(&format!("/opds/collections/{bob_coll}")));
        // OpenSearch description: static, authenticated, points at REST search.
        let (s, h, body) =
            get_with_cookie(fx.app.clone(), "/opds/opensearch.xml", Some(&fx.bob_cookie)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/opensearchdescription+xml")
        );
        let text = String::from_utf8_lossy(&body).into_owned();
        assert!(text.contains("<ShortName>Libri</ShortName>"), "{text}");
        assert!(text.contains("/api/v1/search?q={searchTerms}"), "{text}");
        // Unauthenticated OpenSearch is the same 401 + challenge as the feeds.
        let (s, h, _) = get_with_cookie(fx.app.clone(), "/opds/opensearch.xml", None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert!(
            h.get(header::WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .contains("Basic")
        );
    }

    #[tokio::test]
    async fn opds_acquisition_feed_filtered_and_links() {
        let fx = file_fixture().await;
        let alice_coll = collection_uuid_via_api(fx.app.clone(), &fx.alice_cookie).await;
        let bob_coll = collection_uuid_via_api(fx.app.clone(), &fx.bob_cookie).await;

        // Alice's feed: own + shared books only, download + own-source
        // cover links, no bob-only titles and no bob download links.
        let (s, h, body) = get_with_cookie(
            fx.app.clone(),
            &format!("/opds/collections/{alice_coll}"),
            Some(&fx.alice_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/atom+xml; charset=utf-8")
        );
        let text = String::from_utf8_lossy(&body).into_owned();
        assert!(text.contains("Alice Only"), "alice feed: {text}");
        assert!(text.contains("Both Worlds"), "alice feed: {text}");
        assert!(!text.contains("Bob Only"), "bob book must not leak: {text}");
        assert!(
            !text.contains("Lying Epub"),
            "bob book must not leak: {text}"
        );
        assert!(
            text.contains(&format!(
                "/api/v1/books/{}/files/{}/download",
                fx.alice_book_uuid, fx.alice_file_id
            )),
            "alice download link: {text}"
        );
        assert!(
            text.contains(&format!("/api/v1/books/{}/cover", fx.both_book_uuid)),
            "cover sourced from alice file must be linked for alice: {text}"
        );
        assert!(
            !text.contains(&format!(
                "/api/v1/books/{}/files/{}/download",
                fx.bob_book_uuid, fx.bob_file_id
            )),
            "bob download link must not appear: {text}"
        );

        // Bob's feed: no alice-only book; both-worlds entry links his
        // own file but not alice's file, and not the alice-sourced cover.
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            &format!("/opds/collections/{bob_coll}"),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let text = String::from_utf8_lossy(&body).into_owned();
        assert!(text.contains("Bob Only"), "bob feed: {text}");
        assert!(text.contains("Both Worlds"), "bob feed: {text}");
        assert!(
            !text.contains("Alice Only"),
            "alice book must not leak: {text}"
        );
        assert!(
            text.contains(&format!(
                "/api/v1/books/{}/files/{}/download",
                fx.both_book_uuid, fx.both_bob_file_id
            )),
            "bob own-file link: {text}"
        );
        assert!(
            !text.contains(&format!(
                "/api/v1/books/{}/files/{}/download",
                fx.both_book_uuid, fx.both_alice_file_id
            )),
            "alice file of shared book must not be linked to bob: {text}"
        );
        assert!(
            !text.contains(&format!("/api/v1/books/{}/cover", fx.both_book_uuid)),
            "alice-sourced cover must not be linked to bob: {text}"
        );
        assert!(
            text.contains(&format!("/api/v1/books/{}/cover", fx.bob_book_uuid)),
            "bob own cover must be linked: {text}"
        );

        // Invisible collection is the identical 404 as a nonexistent uuid.
        let (s1, _, b1) = get_with_cookie(
            fx.app.clone(),
            &format!("/opds/collections/{alice_coll}"),
            Some(&fx.bob_cookie),
        )
        .await;
        let (s2, _, b2) = get_with_cookie(
            fx.app.clone(),
            &format!("/opds/collections/{NONEXISTENT_UUID}"),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s1, StatusCode::NOT_FOUND);
        assert_eq!(s2, StatusCode::NOT_FOUND);
        assert_eq!(
            b1, b2,
            "invisible and nonexistent collection must be identical"
        );

        // Cross-user download through the OPDS link target is the
        // identical 404 as book detail.
        let (_, _, detail_404) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}", fx.alice_book_uuid),
            Some(&fx.bob_cookie),
        )
        .await;
        let (s, _, b) = get_with_cookie(
            fx.app.clone(),
            &format!(
                "/api/v1/books/{}/files/{}/download",
                fx.alice_book_uuid, fx.alice_file_id
            ),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_eq!(b, detail_404);

        // Hidden books drop out of the feed.
        let bob_book = fx.db.get_book_by_uuid(&fx.bob_book_uuid).await.unwrap();
        fx.db.set_book_hidden(bob_book.id, true).await.unwrap();
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            &format!("/opds/collections/{bob_coll}"),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let text = String::from_utf8_lossy(&body).into_owned();
        assert!(
            !text.contains("Bob Only"),
            "hidden book must drop out: {text}"
        );
    }

    #[tokio::test]
    async fn opds_acquisition_pagination_filters_before_paginate() {
        let fx = file_fixture().await;
        let bob_coll = collection_uuid_via_api(fx.app.clone(), &fx.bob_cookie).await;
        // Bob's collection holds 6 visible books (see file_fixture). The
        // feed total is that post-filter count, never a global total.
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            &format!("/opds/collections/{bob_coll}?limit=2&offset=0"),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let text = String::from_utf8_lossy(&body).into_owned();
        assert!(
            text.contains("<opensearch:totalResults>6</opensearch:totalResults>"),
            "{text}"
        );
        assert!(
            text.contains("<opensearch:startIndex>0</opensearch:startIndex>"),
            "{text}"
        );
        assert!(
            text.contains("<opensearch:itemsPerPage>2</opensearch:itemsPerPage>"),
            "{text}"
        );
        assert!(
            text.contains(&format!(
                "rel=\"next\" href=\"/opds/collections/{bob_coll}?limit=2&offset=2\""
            )),
            "{text}"
        );
        assert!(!text.contains("rel=\"previous\""), "{text}");
        // Titles sort by title_sort: first page is Both Worlds + Bob Only.
        assert!(text.contains("Both Worlds"), "{text}");
        assert!(text.contains("Bob Only"), "{text}");
        assert!(
            !text.contains("Ghost Book"),
            "second page must not leak: {text}"
        );
        // Second page: disjoint slice, previous link, no next past the end.
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            &format!("/opds/collections/{bob_coll}?limit=2&offset=4"),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let text = String::from_utf8_lossy(&body).into_owned();
        assert!(
            text.contains("<opensearch:totalResults>6</opensearch:totalResults>"),
            "{text}"
        );
        assert!(
            text.contains("<opensearch:startIndex>4</opensearch:startIndex>"),
            "{text}"
        );
        assert!(text.contains("Lying Mobi"), "{text}");
        assert!(text.contains("No Cache Cover"), "{text}");
        assert!(
            text.contains(&format!(
                "rel=\"previous\" href=\"/opds/collections/{bob_coll}?limit=2&offset=2\""
            )),
            "{text}"
        );
        assert!(
            !text.contains("rel=\"next\""),
            "last page has no next: {text}"
        );
        // Defaults (50/0) and clamping match GET /api/v1/books.
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            &format!("/opds/collections/{bob_coll}?limit=9999&offset=-5"),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let text = String::from_utf8_lossy(&body).into_owned();
        assert!(
            text.contains("<opensearch:itemsPerPage>200</opensearch:itemsPerPage>"),
            "{text}"
        );
        assert!(
            text.contains("<opensearch:startIndex>0</opensearch:startIndex>"),
            "{text}"
        );
        // Bad pagination strings are 400 problem+json (after auth).
        let (s, h, b) = get_with_cookie(
            fx.app.clone(),
            &format!("/opds/collections/{bob_coll}?limit=not-a-number"),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "invalid_input");
        // Unauthenticated beats bad pagination (401, never 400/404).
        let (s, _, _) = get_with_cookie(
            fx.app.clone(),
            &format!("/opds/collections/{bob_coll}?limit=not-a-number"),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn opds_basic_transport_policy_and_bearer() {
        let fx = file_fixture().await;
        let bob = fx.db.get_user_by_name("bob").await.unwrap();
        let (_row, token) = seed_token(&fx.db, bob.id, r#"["read"]"#, None).await;
        // Bearer works on both feeds over the HTTPS-enforced (default) app.
        let (s, _, body) = get_with_auth(fx.app.clone(), "/opds", None, Some(&token)).await;
        assert_eq!(s, StatusCode::OK);
        assert!(String::from_utf8_lossy(&body).contains("bob-priv"));
        let bob_coll = collection_uuid_via_api(fx.app.clone(), &fx.bob_cookie).await;
        let (s, _, _) = get_with_auth(
            fx.app.clone(),
            &format!("/opds/collections/{bob_coll}"),
            None,
            Some(&token),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        // Write-only token is out of scope: identical 401.
        let (_r, write_only) = seed_token(&fx.db, bob.id, r#"["write"]"#, None).await;
        let (s, h, _) = get_with_auth(fx.app.clone(), "/opds", None, Some(&write_only)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert!(
            h.get(header::WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .contains("Basic")
        );

        // Basic happy path (password in the fixture).
        let (s, _, body) = get_with_basic(fx.app.clone(), "/opds", "bob", "bob-password-123").await;
        assert_eq!(s, StatusCode::OK);
        assert!(String::from_utf8_lossy(&body).contains("bob-priv"));
        let (s, _, body) = get_with_basic(
            fx.app.clone(),
            &format!("/opds/collections/{bob_coll}"),
            "bob",
            "bob-password-123",
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(String::from_utf8_lossy(&body).contains("Bob Only"));
        // Wrong password and garbage are the identical 401 shape.
        let (s1, h1, b1) = get_with_basic(fx.app.clone(), "/opds", "bob", "wrong-password").await;
        assert_eq!(s1, StatusCode::UNAUTHORIZED);
        let (s2, _, b2) = get_with_raw_auth(fx.app.clone(), "/opds", None, Some("Basic !!!")).await;
        assert_eq!(s2, StatusCode::UNAUTHORIZED);
        assert_eq!(b1, b2, "wrong vs malformed Basic must be identical");
        assert_eq!(
            h1.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );

        // Refused over plain HTTP by default: `https_enforced=false`
        // without the LAN opt-in, even with the correct password.
        let refused_app = {
            let state = AppState::with_db_and_basic(
                fx._dir.path().to_path_buf(),
                fx.db.clone(),
                false,
                false,
            );
            build_router(state).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
        };
        let (s, _, b) = get_with_basic(refused_app, "/opds", "bob", "bob-password-123").await;
        assert_eq!(
            s,
            StatusCode::UNAUTHORIZED,
            "Basic over plain HTTP must be refused by default: {}",
            String::from_utf8_lossy(&b)
        );
        // LAN-dev opt-in re-enables Basic over HTTP.
        let lan_app = {
            let state = AppState::with_db_and_basic(
                fx._dir.path().to_path_buf(),
                fx.db.clone(),
                false,
                true,
            );
            build_router(state).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
        };
        let (s, _, body) = get_with_basic(lan_app, "/opds", "bob", "bob-password-123").await;
        assert_eq!(s, StatusCode::OK, "LAN opt-in must allow Basic");
        assert!(String::from_utf8_lossy(&body).contains("bob-priv"));

        // REST keeps its contract: Basic on `/me` is still a hard 401
        // (precedence over a good cookie), Basic lives on OPDS only.
        let (s, _, _) =
            get_with_basic(fx.app.clone(), "/api/v1/auth/me", "bob", "bob-password-123").await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn sse_delivers_own_and_suppresses_invisible() {
        let fx = matrix_fixture().await;
        let before = outbox_max(&fx.db).await;
        // Trigger a real edit (commits `book.metadata_edited` atomically).
        let body = serde_json::json!({"title": "Zebra After Edit"}).to_string();
        let (s, _, _) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{}", fx.alice_zebra_uuid),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(outbox_max(&fx.db).await > before);

        // The owner receives the event (replay from `before`).
        let (s, h, text) = read_sse(
            fx.app.clone(),
            Some(&fx.alice_cookie),
            Some(before),
            std::time::Duration::from_millis(2000),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("text/event-stream")
        );
        assert!(text.contains("book.metadata_edited"), "own event: {text}");
        assert!(text.contains(&fx.alice_zebra_uuid), "own uuid: {text}");

        // The other user must NOT receive it (invisible book event).
        let (s, _, text) = read_sse(
            fx.app.clone(),
            Some(&fx.bob_cookie),
            Some(before),
            std::time::Duration::from_millis(1500),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            !text.contains(&fx.alice_zebra_uuid),
            "invisible-book event must be suppressed: {text}"
        );
        assert!(
            !text.contains("book.metadata_edited"),
            "invisible-book event must be suppressed: {text}"
        );

        // Without `Last-Event-ID` only new events arrive: the prior edit
        // is not replayed (client resyncs via REST on first connect).
        let (s, _, text) = read_sse(
            fx.app.clone(),
            Some(&fx.alice_cookie),
            None,
            std::time::Duration::from_millis(1000),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            !text.contains(&fx.alice_zebra_uuid),
            "resync semantics: no history without Last-Event-ID: {text}"
        );

        // Unauthenticated is 401 `problem+json`.
        let (s, h, b) = get_with_cookie(fx.app.clone(), "/api/v1/events", None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "unauthenticated");
    }

    #[tokio::test]
    async fn openapi_lists_opds_and_events() {
        let (_dir, app) = temp_app();
        let (status, _, body) = get(app, "/openapi.json").await;
        assert_eq!(status, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        for (path, method) in [
            ("/opds", "get"),
            ("/opds/opensearch.xml", "get"),
            ("/opds/collections/{uuid}", "get"),
            ("/api/v1/events", "get"),
        ] {
            assert!(
                v["paths"][path][method].is_object(),
                "{method} {path} in spec"
            );
        }
    }

    async fn book_id_by_uuid(db: &lgl_storage::Db, uuid: &str) -> i64 {
        sqlx::query_scalar("SELECT id FROM books WHERE uuid = ?")
            .bind(uuid)
            .fetch_one(db.pool())
            .await
            .unwrap()
    }

    async fn seed_state(
        db: &lgl_storage::Db,
        user: i64,
        book_id: i64,
        rating: i64,
        progress: &str,
        updated_at: &str,
    ) {
        sqlx::query(
            "INSERT INTO user_book_state (user_id, book_id, status, rating, progress_json, updated_at)
             VALUES (?, ?, 'reading', ?, ?, ?)",
        )
        .bind(user)
        .bind(book_id)
        .bind(rating)
        .bind(progress)
        .bind(updated_at)
        .execute(db.pool())
        .await
        .unwrap();
    }

    async fn outbox_count(db: &lgl_storage::Db, topic: &str) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM outbox WHERE topic = ?")
            .bind(topic)
            .fetch_one(db.pool())
            .await
            .unwrap()
    }

    async fn patch_book(
        app: Router,
        uuid: &str,
        cookie: &str,
        patch: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let body = patch.to_string();
        let (s, _, b) = send(
            app,
            "PATCH",
            &format!("/api/v1/books/{uuid}"),
            Some(cookie),
            None,
            Some(&body),
        )
        .await;
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap_or(serde_json::json!({}));
        (s, v)
    }

    #[tokio::test]
    async fn merge_applies_conflict_shelf_and_progress_rules() {
        let fx = matrix_fixture().await;
        let zebra_id = book_id_by_uuid(&fx.db, &fx.alice_zebra_uuid).await;
        // Distinct relations + scalars on each book (PATCH, then pin
        // updated_at so most-recent is deterministic: second is newer).
        let (s, _) = patch_book(
            fx.app.clone(),
            &fx.alice_zebra_uuid,
            &fx.alice_cookie,
            serde_json::json!({"language": "en", "description": "zebra desc",
                "authors": ["Zebra Author"], "tags": ["zebra-tag"],
                "identifiers": {"isbn": "111", "lccn": "zebra-lccn"}}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = patch_book(
            fx.app.clone(),
            &fx.alice_second_uuid,
            &fx.alice_cookie,
            serde_json::json!({"language": "fr", "description": "second desc",
                "authors": ["Second Author"], "tags": ["second-tag"],
                "identifiers": {"isbn": "222", "lccn": "second-lccn"}}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        sqlx::query("UPDATE books SET updated_at = '2026-01-01 00:00:00' WHERE id = ?")
            .bind(zebra_id)
            .execute(fx.db.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE books SET updated_at = '2026-06-01 00:00:00' WHERE id = ?")
            .bind(fx.alice_second_id)
            .execute(fx.db.pool())
            .await
            .unwrap();
        // Shelves: one per book (union must put the survivor on both).
        async fn make_shelf(app: Router, cookie: &str, name: &str, book: &str) -> String {
            let body = serde_json::json!({"name": name}).to_string();
            let (s, _, b) = send(
                app.clone(),
                "POST",
                "/api/v1/shelves",
                Some(cookie),
                None,
                Some(&body),
            )
            .await;
            assert_eq!(s, StatusCode::CREATED);
            let shelf = serde_json::from_slice::<serde_json::Value>(&b).unwrap()["uuid"]
                .as_str()
                .unwrap()
                .to_string();
            let body = serde_json::json!({"book_uuid": book}).to_string();
            let (s, _, _) = send(
                app,
                "POST",
                &format!("/api/v1/shelves/{shelf}/books"),
                Some(cookie),
                None,
                Some(&body),
            )
            .await;
            assert_eq!(s, StatusCode::NO_CONTENT);
            shelf
        }
        let shelf_a = make_shelf(
            fx.app.clone(),
            &fx.alice_cookie,
            "Shelf A",
            &fx.alice_zebra_uuid,
        )
        .await;
        let shelf_b = make_shelf(
            fx.app.clone(),
            &fx.alice_cookie,
            "Shelf B",
            &fx.alice_second_uuid,
        )
        .await;
        // Per-user state: alice has an older row on the survivor and a
        // newer row on the loser; bob has only a row on the survivor.
        let alice = fx.db.get_user_by_name("alice").await.unwrap();
        let bob = fx.db.get_user_by_name("bob").await.unwrap();
        seed_state(
            &fx.db,
            alice.id,
            zebra_id,
            3,
            r#"{"v":1,"percent":10}"#,
            "2026-01-01 00:00:00",
        )
        .await;
        seed_state(
            &fx.db,
            alice.id,
            fx.alice_second_id,
            5,
            r#"{"v":1,"percent":90}"#,
            "2026-06-01 00:00:00",
        )
        .await;
        seed_state(
            &fx.db,
            bob.id,
            zebra_id,
            4,
            r#"{"v":1,"percent":30}"#,
            "2026-02-01 00:00:00",
        )
        .await;
        // Bob's older row on the loser loses to his survivor row and
        // must remain on the (hidden) loser as provenance.
        seed_state(
            &fx.db,
            bob.id,
            fx.alice_second_id,
            1,
            r#"{"v":1,"percent":5}"#,
            "2025-01-01 00:00:00",
        )
        .await;
        // Merge, default survivor = first listed.
        let body = serde_json::json!({"book_uuids": [fx.alice_zebra_uuid, fx.alice_second_uuid]})
            .to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/merge",
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["survivor_uuid"], fx.alice_zebra_uuid);
        assert_eq!(v["merged_from"], serde_json::json!([fx.alice_second_uuid]));
        // Conflict outcomes: the newer loser wins title/language/
        // description; relations are unioned; identifiers most-recent
        // per scheme; files unioned.
        let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
        assert_eq!(v["title"], "Alice Second");
        assert_eq!(v["title_sort"], "alice second");
        assert_eq!(v["language"], "fr");
        assert_eq!(v["files"].as_array().unwrap().len(), 2);
        assert_eq!(v["authors"], "Zebra Author, Second Author");
        assert_eq!(v["tags"], serde_json::json!(["second-tag", "zebra-tag"]));
        assert_eq!(v["identifiers"]["isbn"], "222");
        assert_eq!(v["identifiers"]["lccn"], "second-lccn");
        // Description is not on the detail DTO; verify via the row.
        let desc: Option<String> = sqlx::query_scalar("SELECT description FROM books WHERE id = ?")
            .bind(zebra_id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
        assert_eq!(desc.as_deref(), Some("second desc"));
        // Loser hidden; both shelves now hold the survivor.
        let (s, _, _) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{}", fx.alice_second_uuid),
            Some(&fx.alice_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "loser is hidden (plain 404)");
        for shelf in [&shelf_a, &shelf_b] {
            let (s, _, b) = get_with_cookie(
                fx.app.clone(),
                &format!("/api/v1/shelves/{shelf}"),
                Some(&fx.alice_cookie),
            )
            .await;
            assert_eq!(s, StatusCode::OK);
            let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
            assert_eq!(v["book_count"], 1);
            assert_eq!(v["books"][0]["uuid"], fx.alice_zebra_uuid);
        }
        // Progress: alice's newer row won; bob's row followed (it was
        // already on the survivor). The losing row stays on the hidden
        // loser (provenance, verified below).
        let (rating, progress): (Option<i64>, Option<String>) = sqlx::query_as(
            "SELECT rating, progress_json FROM user_book_state
                             WHERE user_id = ? AND book_id = ?",
        )
        .bind(alice.id)
        .bind(zebra_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
        assert_eq!(rating, Some(5));
        assert_eq!(progress.as_deref(), Some(r#"{"v":1,"percent":90}"#));
        let bob_rating: Option<i64> = sqlx::query_scalar(
            "SELECT rating FROM user_book_state
                                 WHERE user_id = ? AND book_id = ?",
        )
        .bind(bob.id)
        .bind(zebra_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
        assert_eq!(bob_rating, Some(4));
        // The winner row moved off the loser; the losing row stayed.
        let alice_loser: Option<i64> = sqlx::query_scalar(
            "SELECT rating FROM user_book_state
                                 WHERE user_id = ? AND book_id = ?",
        )
        .bind(alice.id)
        .bind(fx.alice_second_id)
        .fetch_optional(fx.db.pool())
        .await
        .unwrap();
        assert_eq!(alice_loser, None, "winner row moved off the loser");
        let bob_loser: Option<i64> = sqlx::query_scalar(
            "SELECT rating FROM user_book_state
                                 WHERE user_id = ? AND book_id = ?",
        )
        .bind(bob.id)
        .bind(fx.alice_second_id)
        .fetch_optional(fx.db.pool())
        .await
        .unwrap();
        assert_eq!(bob_loser, Some(1), "losing row stays on the hidden loser");
        // Provenance + audit.
        let prov: String = sqlx::query_scalar("SELECT provenance_json FROM books WHERE id = ?")
            .bind(zebra_id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
        let prov: serde_json::Value = serde_json::from_str(&prov).unwrap();
        assert_eq!(
            prov["merged_from"],
            serde_json::json!([fx.alice_second_uuid])
        );
        let loser_prov: String =
            sqlx::query_scalar("SELECT provenance_json FROM books WHERE id = ?")
                .bind(fx.alice_second_id)
                .fetch_one(fx.db.pool())
                .await
                .unwrap();
        let loser_prov: serde_json::Value = serde_json::from_str(&loser_prov).unwrap();
        assert_eq!(loser_prov["merged_into_uuid"], fx.alice_zebra_uuid);
        let hidden: i64 = sqlx::query_scalar("SELECT hidden FROM books WHERE id = ?")
            .bind(fx.alice_second_id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
        assert_eq!(hidden, 1);
        assert_eq!(outbox_count(&fx.db, "book.merged").await, 1);
        let payload: String = sqlx::query_scalar(
            "SELECT payload_json FROM outbox WHERE topic = 'book.merged' ORDER BY id DESC LIMIT 1",
        )
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
        assert!(payload.contains(&fx.alice_zebra_uuid), "{payload}");
        // Repeat is the generic 422 with no second audit row.
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/merge",
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "not_editable");
        assert_eq!(outbox_count(&fx.db, "book.merged").await, 1);
    }

    #[tokio::test]
    async fn merge_authz_zero_writes_and_survivor_selection() {
        let fx = matrix_fixture().await;
        let zebra_id = book_id_by_uuid(&fx.db, &fx.alice_zebra_uuid).await;
        // Pin distinct languages + recency (zebra newer, loser-older
        // is the locked holder for the title below).
        let (s, _) = patch_book(
            fx.app.clone(),
            &fx.alice_zebra_uuid,
            &fx.alice_cookie,
            serde_json::json!({"language": "en"}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = patch_book(
            fx.app.clone(),
            &fx.alice_second_uuid,
            &fx.alice_cookie,
            serde_json::json!({"language": "fr"}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        sqlx::query("UPDATE books SET updated_at = '2026-06-01 00:00:00' WHERE id = ?")
            .bind(zebra_id)
            .execute(fx.db.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE books SET updated_at = '2026-01-01 00:00:00' WHERE id = ?")
            .bind(fx.alice_second_id)
            .execute(fx.db.pool())
            .await
            .unwrap();
        // Cross-user merge (alice + bob's invisible book) is the
        // generic 422 — byte-identical to the nonexistent mix — and
        // writes nothing (re-read proves it).
        let body =
            serde_json::json!({"book_uuids": [fx.alice_zebra_uuid, fx.bob_zebra_uuid]}).to_string();
        let (s1, _, b1) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/merge",
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s1, StatusCode::UNPROCESSABLE_ENTITY);
        let v: serde_json::Value = serde_json::from_slice(&b1).unwrap();
        assert_eq!(v["title"], "not_editable");
        let body2 =
            serde_json::json!({"book_uuids": [fx.alice_zebra_uuid, NONEXISTENT_UUID]}).to_string();
        let (s2, _, b2) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/merge",
            Some(&fx.alice_cookie),
            None,
            Some(&body2),
        )
        .await;
        assert_eq!(s2, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(b1, b2, "invisible and nonexistent mixes are identical");
        let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
        assert_eq!(v["language"], "en", "rejected merge wrote nothing");
        assert_eq!(outbox_count(&fx.db, "book.merged").await, 0);
        // Bob merging alice's invisible book is the same generic 422.
        let body =
            serde_json::json!({"book_uuids": [fx.bob_zebra_uuid, fx.alice_zebra_uuid]}).to_string();
        let (s, _, _) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/merge",
            Some(&fx.bob_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        // Read-only collections do not suffice (bob has read only).
        // Bob's two duplicate-group books are both visible to him.
        let bob_dups: Vec<String> =
            sqlx::query_scalar("SELECT uuid FROM books WHERE title LIKE 'Bob Dup%' ORDER BY id")
                .fetch_all(fx.db.pool())
                .await
                .unwrap();
        assert_eq!(bob_dups.len(), 2);
        let body = serde_json::json!({"book_uuids": bob_dups}).to_string();
        let (s, _, _) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/merge",
            Some(&fx.bob_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::UNPROCESSABLE_ENTITY,
            "read-only is not writable"
        );
        // Survivor selection + locked-wins: lock the loser's title
        // (zebra, older than the survivor second? No — zebra is newer
        // here; locking makes *its* title win over the survivor's).
        // `into` picks the second book as survivor.
        sqlx::query("UPDATE books SET metadata_locked_json = '[\"title\"]' WHERE id = ?")
            .bind(zebra_id)
            .execute(fx.db.pool())
            .await
            .unwrap();
        let body = serde_json::json!({"book_uuids": [fx.alice_zebra_uuid, fx.alice_second_uuid], "into": fx.alice_second_uuid}).to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/merge",
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["survivor_uuid"], fx.alice_second_uuid);
        assert_eq!(v["merged_from"], serde_json::json!([fx.alice_zebra_uuid]));
        let v = detail_json(fx.app.clone(), &fx.alice_second_uuid, &fx.alice_cookie).await;
        // Locked loser title beat the (unlocked) survivor title despite
        // the survivor choice; unlocked language follows recency
        // (zebra is newer, so `en` wins).
        assert_eq!(v["title"], "Alice Zebra");
        assert_eq!(v["language"], "en");
        // The survivor inherited the lock: title is now uneditable.
        let (s, v) = patch_book(
            fx.app.clone(),
            &fx.alice_second_uuid,
            &fx.alice_cookie,
            serde_json::json!({"title": "New Title"}),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(v["title"], "locked_field");
        // Limits are 400 (shape checks precede authz, so these hold
        // even though one participant is now hidden).
        for body in [
            serde_json::json!({"book_uuids": []}).to_string(),
            serde_json::json!({"book_uuids": [fx.alice_second_uuid]}).to_string(),
            serde_json::json!({"book_uuids": vec![fx.alice_second_uuid.clone(); 21]}).to_string(),
            serde_json::json!({"book_uuids": [fx.alice_second_uuid, fx.bob_zebra_uuid], "into": fx.alice_zebra_uuid}).to_string(),
        ] {
            let (s, _, _) = send(
                fx.app.clone(), "POST", "/api/v1/books/merge",
                Some(&fx.alice_cookie), None, Some(&body),
            )
            .await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
        }
        // Unauthenticated is 401; a read-scoped token fails the same way.
        let body = serde_json::json!({"book_uuids": [fx.alice_second_uuid, fx.bob_zebra_uuid]})
            .to_string();
        let (s, _, _) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/merge",
            None,
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let alice = fx.db.get_user_by_name("alice").await.unwrap();
        let (_r, read_token) = seed_token(&fx.db, alice.id, r#"["read"]"#, None).await;
        let (s, _, _) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/merge",
            None,
            Some(&read_token),
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn split_state_follows_the_file_and_shelves_stay() {
        let fx = matrix_fixture().await;
        let zebra_id = book_id_by_uuid(&fx.db, &fx.alice_zebra_uuid).await;
        // A second present file on the zebra book.
        let f2 = fx
            .db
            .insert_file(
                zebra_id,
                fx.alice_coll_id,
                "zebra-extra.epub",
                "zebra-extra.epub",
                "epub",
                10,
                1,
                "fp-merge-split-extra",
                None,
            )
            .await
            .unwrap();
        let f1_id: i64 =
            sqlx::query_scalar("SELECT id FROM book_files WHERE book_id = ? AND id != ?")
                .bind(zebra_id)
                .bind(f2.id)
                .fetch_one(fx.db.pool())
                .await
                .unwrap();
        // Shelf on the source (must stay with the source).
        let body = serde_json::json!({"name": "Split Shelf"}).to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/shelves",
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);
        let shelf_uuid = serde_json::from_slice::<serde_json::Value>(&b).unwrap()["uuid"]
            .as_str()
            .unwrap()
            .to_string();
        let body = serde_json::json!({"book_uuid": fx.alice_zebra_uuid}).to_string();
        let (s, _, _) = send(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/shelves/{shelf_uuid}/books"),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        // Per-user state: alice read f2 (uuid spelling), bob read f1
        // (id spelling), admin has no file reference (must stay).
        let alice = fx.db.get_user_by_name("alice").await.unwrap();
        let bob = fx.db.get_user_by_name("bob").await.unwrap();
        let admin = fx.db.get_user_by_name("admin").await.unwrap();
        let progress = serde_json::json!({"v": 1, "file_uuid": f2.uuid, "percent": 70}).to_string();
        seed_state(
            &fx.db,
            alice.id,
            zebra_id,
            4,
            &progress,
            "2026-06-01 00:00:00",
        )
        .await;
        let progress = serde_json::json!({"v": 1, "file_id": f1_id, "percent": 20}).to_string();
        seed_state(
            &fx.db,
            bob.id,
            zebra_id,
            2,
            &progress,
            "2026-06-01 00:00:00",
        )
        .await;
        seed_state(
            &fx.db,
            admin.id,
            zebra_id,
            5,
            r#"{"v":1,"percent":50}"#,
            "2026-06-01 00:00:00",
        )
        .await;
        // Split f2 into a new book.
        let body = serde_json::json!({"file_ids": [f2.id]}).to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/books/{}/split", fx.alice_zebra_uuid),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["source_uuid"], fx.alice_zebra_uuid);
        assert_eq!(v["file_ids"], serde_json::json!([f2.id]));
        let new_uuid = v["new_book_uuid"].as_str().unwrap().to_string();
        let new_id = book_id_by_uuid(&fx.db, &new_uuid).await;
        // Files partitioned; metadata copied (same title).
        let src = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
        let new_book = detail_json(fx.app.clone(), &new_uuid, &fx.alice_cookie).await;
        assert_eq!(src["files"].as_array().unwrap().len(), 1);
        assert_eq!(new_book["files"].as_array().unwrap().len(), 1);
        assert_eq!(new_book["title"], src["title"]);
        // Progress followed the file: alice (f2) moved, bob (f1) and
        // admin (no ref) stayed. Ratings travelled with their rows.
        let owner: i64 = sqlx::query_scalar(
            "SELECT book_id FROM user_book_state WHERE user_id = ? AND rating = 4",
        )
        .bind(alice.id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
        assert_eq!(owner, new_id, "alice's f2 progress follows f2");
        let owner: i64 = sqlx::query_scalar(
            "SELECT book_id FROM user_book_state WHERE user_id = ? AND rating = 2",
        )
        .bind(bob.id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
        assert_eq!(owner, zebra_id, "bob's f1 progress stays");
        let owner: i64 = sqlx::query_scalar(
            "SELECT book_id FROM user_book_state WHERE user_id = ? AND rating = 5",
        )
        .bind(admin.id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
        assert_eq!(
            owner, zebra_id,
            "progress without a file reference stays (never guess)"
        );
        // Shelves stayed with the source (no new-book shelf row).
        let (s, _, b) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/shelves/{shelf_uuid}"),
            Some(&fx.alice_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["book_count"], 1);
        assert_eq!(v["books"][0]["uuid"], fx.alice_zebra_uuid);
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM shelf_books sb
             JOIN shelves s ON s.id = sb.shelf_id
             WHERE s.uuid = ? AND sb.book_id = ?",
        )
        .bind(&shelf_uuid)
        .bind(new_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
        assert_eq!(n, 0, "the new book is not shelved");
        // Provenance + audit; repeat is 422 with no duplicate book.
        let prov: String = sqlx::query_scalar("SELECT provenance_json FROM books WHERE id = ?")
            .bind(new_id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
        let prov: serde_json::Value = serde_json::from_str(&prov).unwrap();
        assert_eq!(prov["split_from_uuid"], fx.alice_zebra_uuid);
        assert_eq!(outbox_count(&fx.db, "book.split").await, 1);
        let body = serde_json::json!({"file_ids": [f2.id]}).to_string();
        let (s, _, _) = send(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/books/{}/split", fx.alice_zebra_uuid),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(outbox_count(&fx.db, "book.split").await, 1);
    }

    #[tokio::test]
    async fn split_authz_zero_writes() {
        let fx = matrix_fixture().await;
        let zebra_id = book_id_by_uuid(&fx.db, &fx.alice_zebra_uuid).await;
        // Two present files on zebra so both valid and invalid splits
        // are reachable.
        let f2 = fx
            .db
            .insert_file(
                zebra_id,
                fx.alice_coll_id,
                "zebra-extra.epub",
                "zebra-extra.epub",
                "epub",
                10,
                1,
                "fp-split-authz-extra",
                None,
            )
            .await
            .unwrap();
        let f1_id: i64 =
            sqlx::query_scalar("SELECT id FROM book_files WHERE book_id = ? AND id != ?")
                .bind(zebra_id)
                .bind(f2.id)
                .fetch_one(fx.db.pool())
                .await
                .unwrap();
        let split =
            async |app: Router, uuid: &str, cookie: Option<&str>, ids: serde_json::Value| {
                let body = serde_json::json!({"file_ids": ids}).to_string();
                send(
                    app,
                    "POST",
                    &format!("/api/v1/books/{uuid}/split"),
                    cookie,
                    None,
                    Some(&body),
                )
                .await
            };
        // Bob (invisible book, read-only) cannot split alice's book —
        // generic 422, zero writes (file counts + audit unchanged).
        let (s, _, b) = split(
            fx.app.clone(),
            &fx.alice_zebra_uuid,
            Some(&fx.bob_cookie),
            serde_json::json!([f2.id]),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "not_editable");
        let src = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
        assert_eq!(
            src["files"].as_array().unwrap().len(),
            2,
            "rejected split moved nothing"
        );
        assert_eq!(outbox_count(&fx.db, "book.split").await, 0);
        // Nonexistent source is the same generic 422.
        let (s, _, b2) = split(
            fx.app.clone(),
            NONEXISTENT_UUID,
            Some(&fx.alice_cookie),
            serde_json::json!([f2.id]),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(b, b2, "invisible and nonexistent splits are identical");
        // Unknown / foreign / missing file ids are the same generic 422.
        let bob_file: i64 = sqlx::query_scalar(
            "SELECT bf.id FROM book_files bf
             JOIN books b ON b.id = bf.book_id
             WHERE b.uuid = ? ORDER BY bf.id LIMIT 1",
        )
        .bind(&fx.bob_zebra_uuid)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
        for ids in [
            serde_json::json!([999999]),
            serde_json::json!([bob_file]),
            serde_json::json!([f1_id, f2.id]),
        ] {
            let (s, _, _) = split(
                fx.app.clone(),
                &fx.alice_zebra_uuid,
                Some(&fx.alice_cookie),
                ids,
            )
            .await;
            assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        }
        assert_eq!(outbox_count(&fx.db, "book.split").await, 0);
        // A missing file cannot be split (only `present` files move).
        fx.db.mark_missing(&[f2.id]).await.unwrap();
        let (s, _, _) = split(
            fx.app.clone(),
            &fx.alice_zebra_uuid,
            Some(&fx.alice_cookie),
            serde_json::json!([f2.id]),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        // Restore + read-only block: bob cannot split his own
        // read-only book even though it is visible to him.
        fx.db.set_file_present(f2.id).await.unwrap();
        // Bob cannot split his own read-only book either (his book is
        // visible to him but has no writable collection; its only file
        // also cannot be the last file left — both fail 422).
        let (s, _, _) = split(
            fx.app.clone(),
            &fx.bob_zebra_uuid,
            Some(&fx.bob_cookie),
            serde_json::json!([bob_file]),
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        // Empty list is 400; unauthenticated is 401.
        let (s, _, _) = split(
            fx.app.clone(),
            &fx.alice_zebra_uuid,
            Some(&fx.alice_cookie),
            serde_json::json!([]),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _, _) = split(
            fx.app.clone(),
            &fx.alice_zebra_uuid,
            None,
            serde_json::json!([f2.id]),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert_eq!(outbox_count(&fx.db, "book.split").await, 0);
    }
}
