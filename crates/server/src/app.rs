//! HTTP router wiring (thin file: routes + shared layers).
//!
//! Handlers live in their domain modules; the OpenAPI document is
//! [`crate::doc::ApiDoc`]. Security headers (plan section 8.2) are
//! applied to every response via `SetResponseHeaderLayer`; HSTS is
//! sent when `https_enforced` is on. CORS is deny-by-default: no
//! `CorsLayer` is installed.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, delete, get, patch, post};
use tower_http::set_header::SetResponseHeaderLayer;
use utoipa::OpenApi;

use crate::auth::{login, logout, me};
use crate::book_detail::book_detail;
use crate::book_move::move_books;
use crate::books::list_books;
use crate::bulk_edit::bulk_edit_book;
use crate::collections::{create_collection, delete_collection, list_collections};
use crate::content::book_file_content;
use crate::cover::book_cover;
use crate::doc::ApiDoc;
use crate::download::download_book_file;
use crate::edit::patch_book;
use crate::errors::{not_found_response, problem};
use crate::events::events_stream;
use crate::health::{healthz, readyz};
use crate::jobs::{cancel_job, get_job, list_jobs};
use crate::listings::{list_duplicates, list_missing};
use crate::merge::merge_books;
use crate::opds_acquisition::opds_collection_acquisition;
use crate::opds_feeds::{opds_navigation, opds_opensearch_description};
use crate::progress::{get_progress, put_progress};
use crate::provider_candidates::provider_candidates;
use crate::reader::reader_config;
use crate::reading::list_reading;
use crate::scan::trigger_scan;
use crate::scan_admin::{list_admin_scans, release_admin_scan_lock};
use crate::search::search_books;
use crate::search_text::search_text_endpoint;
use crate::shelf_books::{add_shelf_book, add_shelf_books_batch, remove_shelf_book};
use crate::shelves::{create_shelf, delete_shelf, get_shelf, list_shelves};
use crate::split::split_book;
use crate::state::AppState;
use crate::suggestions::{
    accept_suggestion, dismiss_suggestion, list_suggestions, refresh_suggestions,
};
use crate::tokens::{issue_token, list_tokens, regenerate_token, revoke_token};
use crate::uploads::upload_book;
use crate::users::{
    create_admin_user, list_admin_user_sessions, list_admin_users, patch_admin_user,
    reset_admin_user_password, revoke_admin_user_session,
};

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

/// Authoritative route table: one line per route path.
/// [`build_router`] registers exactly these paths (in this order, so
/// static-vs-dynamic matching is unchanged); the spec-coverage test
/// (`contract_spec_tests`) derives its expected path set from
/// [`route_paths`] (which derives from this table) and probes the
/// served methods, so adding a route here without a utoipa annotation
/// fails the test instead of shipping undocumented. New routes must
/// add one line here (plus the utoipa `paths(...)` entry in `doc.rs`).
pub(crate) fn route_table() -> Vec<(&'static str, MethodRouter<AppState>)> {
    vec![
        ("/healthz", get(healthz).fallback(method_not_allowed)),
        ("/readyz", get(readyz).fallback(method_not_allowed)),
        (
            "/openapi.json",
            get(openapi_json).fallback(method_not_allowed),
        ),
        (
            "/api/v1/auth/login",
            post(login).fallback(method_not_allowed),
        ),
        (
            "/api/v1/auth/logout",
            post(logout).fallback(method_not_allowed),
        ),
        ("/api/v1/auth/me", get(me).fallback(method_not_allowed)),
        (
            "/api/v1/auth/tokens",
            get(list_tokens)
                .post(issue_token)
                .fallback(method_not_allowed),
        ),
        (
            "/api/v1/auth/tokens/{id}",
            delete(revoke_token).fallback(method_not_allowed),
        ),
        (
            "/api/v1/auth/tokens/{id}/regenerate",
            post(regenerate_token).fallback(method_not_allowed),
        ),
        (
            "/api/v1/collections",
            get(list_collections)
                .post(create_collection)
                .fallback(method_not_allowed),
        ),
        (
            "/api/v1/collections/{name}",
            delete(delete_collection).fallback(method_not_allowed),
        ),
        (
            "/api/v1/collections/{name}/scan",
            post(trigger_scan).fallback(method_not_allowed),
        ),
        (
            "/api/v1/books",
            get(list_books).fallback(method_not_allowed),
        ),
        (
            "/api/v1/books/{uuid}",
            get(book_detail)
                .patch(patch_book)
                .fallback(method_not_allowed),
        ),
        (
            "/api/v1/books/{uuid}/provider-candidates",
            get(provider_candidates).fallback(method_not_allowed),
        ),
        (
            "/api/v1/books/{uuid}/progress",
            get(get_progress)
                .put(put_progress)
                .fallback(method_not_allowed),
        ),
        (
            "/api/v1/books/bulk-edit",
            post(bulk_edit_book).fallback(method_not_allowed),
        ),
        (
            "/api/v1/books/merge",
            post(merge_books).fallback(method_not_allowed),
        ),
        (
            "/api/v1/books/move",
            post(move_books).fallback(method_not_allowed),
        ),
        (
            "/api/v1/books/{uuid}/split",
            post(split_book).fallback(method_not_allowed),
        ),
        (
            "/api/v1/books/missing",
            get(list_missing).fallback(method_not_allowed),
        ),
        (
            "/api/v1/duplicates",
            get(list_duplicates).fallback(method_not_allowed),
        ),
        (
            "/api/v1/suggestions",
            get(list_suggestions).fallback(method_not_allowed),
        ),
        (
            "/api/v1/suggestions/refresh",
            post(refresh_suggestions).fallback(method_not_allowed),
        ),
        (
            "/api/v1/suggestions/{id}/accept",
            post(accept_suggestion).fallback(method_not_allowed),
        ),
        (
            "/api/v1/suggestions/{id}/dismiss",
            post(dismiss_suggestion).fallback(method_not_allowed),
        ),
        (
            "/api/v1/search",
            get(search_books).fallback(method_not_allowed),
        ),
        (
            "/api/v1/search/text",
            get(search_text_endpoint).fallback(method_not_allowed),
        ),
        (
            "/api/v1/reading",
            get(list_reading).fallback(method_not_allowed),
        ),
        (
            "/api/v1/shelves",
            get(list_shelves)
                .post(create_shelf)
                .fallback(method_not_allowed),
        ),
        (
            "/api/v1/shelves/{uuid}",
            get(get_shelf)
                .delete(delete_shelf)
                .fallback(method_not_allowed),
        ),
        (
            "/api/v1/shelves/{uuid}/books",
            post(add_shelf_book).fallback(method_not_allowed),
        ),
        (
            "/api/v1/shelves/{uuid}/books/batch",
            post(add_shelf_books_batch).fallback(method_not_allowed),
        ),
        (
            "/api/v1/shelves/{uuid}/books/{book_uuid}",
            delete(remove_shelf_book).fallback(method_not_allowed),
        ),
        (
            "/api/v1/books/{uuid}/files/{file_id}/download",
            get(download_book_file).fallback(method_not_allowed),
        ),
        (
            "/api/v1/books/{uuid}/files/{file_id}/content",
            get(book_file_content).fallback(method_not_allowed),
        ),
        (
            "/api/v1/reader-config",
            get(reader_config).fallback(method_not_allowed),
        ),
        (
            "/api/v1/books/{uuid}/cover",
            get(book_cover).fallback(method_not_allowed),
        ),
        ("/opds", get(opds_navigation).fallback(method_not_allowed)),
        (
            "/opds/opensearch.xml",
            get(opds_opensearch_description).fallback(method_not_allowed),
        ),
        (
            "/opds/collections/{uuid}",
            get(opds_collection_acquisition).fallback(method_not_allowed),
        ),
        (
            "/api/v1/events",
            get(events_stream).fallback(method_not_allowed),
        ),
        (
            "/api/v1/admin/users",
            get(list_admin_users)
                .post(create_admin_user)
                .fallback(method_not_allowed),
        ),
        (
            "/api/v1/admin/users/{username}",
            patch(patch_admin_user).fallback(method_not_allowed),
        ),
        (
            "/api/v1/admin/users/{username}/password",
            post(reset_admin_user_password).fallback(method_not_allowed),
        ),
        (
            "/api/v1/admin/users/{username}/sessions",
            get(list_admin_user_sessions).fallback(method_not_allowed),
        ),
        (
            "/api/v1/admin/users/{username}/sessions/{prefix}",
            delete(revoke_admin_user_session).fallback(method_not_allowed),
        ),
        (
            "/api/v1/admin/jobs",
            get(list_jobs).fallback(method_not_allowed),
        ),
        (
            "/api/v1/admin/jobs/{id}",
            get(get_job).fallback(method_not_allowed),
        ),
        (
            "/api/v1/admin/jobs/{id}/cancel",
            post(cancel_job).fallback(method_not_allowed),
        ),
        (
            "/api/v1/admin/scans",
            get(list_admin_scans).fallback(method_not_allowed),
        ),
        (
            "/api/v1/admin/collections/{name}/scan-lock/release",
            post(release_admin_scan_lock).fallback(method_not_allowed),
        ),
        (
            "/api/v1/uploads",
            // Uploads enforce their own `max_upload_bytes` cap while
            // streaming to quarantine, so Axum's 2 MB default body
            // limit must not clip them. Scoped to this route only —
            // every other route keeps the default (the login
            // oversize contract depends on it).
            post(upload_book)
                .layer(axum::extract::DefaultBodyLimit::disable())
                .fallback(method_not_allowed),
        ),
    ]
}

/// Route path templates registered by [`build_router`], derived from
/// [`route_table`] (the single source the router is built from).
/// Test-only: the production binary has no use for the path list.
#[cfg(test)]
pub(crate) fn route_paths() -> Vec<&'static str> {
    route_table().into_iter().map(|(path, _)| path).collect()
}

pub fn build_router(state: AppState) -> Router {
    let https_enforced = state.https_enforced;
    let reader_base_for_guard = state.reader_base_url.clone();
    let app_base_for_guard = state.base_url.clone();
    // App CSP is fixed for the process: `frame-src` must name the
    // isolated reader origin so the app page may embed it (the
    // reader CSP's `frame-ancestors` does the inverse check).
    // Built from the validated origin only; anything unparsable
    // falls back to `frame-src` via `default-src 'self'`.
    let app_csp_value = HeaderValue::from_str(&crate::reader_origin::app_csp(
        reader_base_for_guard.as_deref(),
    ))
    .unwrap_or_else(|_| HeaderValue::from_static("default-src 'self'; frame-ancestors 'none'"));
    let mut inner: Router<AppState> = Router::new();
    for (path, method_router) in route_table() {
        inner = inner.route(path, method_router);
    }
    let mut router = inner
        .fallback(crate::frontend::fallback)
        .with_state(state)
        // Isolated reader origin (Host-header routing, plan §12):
        // innermost layer, so its short-circuit 404s still flow
        // through the outer security-header layers. On the reader
        // origin only the reader document + hashed assets survive;
        // every other path (including /api/*) is the identical 404
        // here — the reader origin carries no privileged API and
        // never sets a cookie. See `crate::reader_origin`.
        .layer(axum::middleware::from_fn(
            move |req: axum::http::Request<Body>, next: Next| {
                let reader_base = reader_base_for_guard.clone();
                let app_base = app_base_for_guard.clone();
                async move {
                    if crate::reader_origin::is_reader_host(req.headers(), reader_base.as_deref())
                        && !crate::reader_origin::is_reader_path(req.uri().path())
                    {
                        return crate::reader_origin::reader_not_found(app_base.as_deref());
                    }
                    next.run(req).await
                }
            },
        ))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            HeaderName::from_static("referrer-policy"),
            HeaderValue::from_static("no-referrer"),
        ))
        // `if_not_present` (not `overriding`) so the inline-content
        // endpoint can set its own stricter sandboxed CSP
        // (`default-src 'none'; sandbox`, plan §12) and the reader
        // origin its own CSP (`crate::reader_origin`) per-response;
        // every other handler sets no CSP and gets this app default
        // (`frame-src` names the reader origin when isolated).
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CONTENT_SECURITY_POLICY,
            app_csp_value,
        ))
        // `if_not_present` (not `overriding`) so the isolated reader
        // origin can set its own framing policy
        // (`ALLOW-FROM <app-origin>` / `SAMEORIGIN`, see
        // `crate::reader_origin`) per-response; every other handler
        // sets no XFO and gets this app default `DENY`.
        .layer(SetResponseHeaderLayer::if_not_present(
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
