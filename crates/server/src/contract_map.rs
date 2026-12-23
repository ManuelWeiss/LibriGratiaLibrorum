//! Route-to-contract-test map (both-ways coverage is enforced by
//! `contract_spec_tests`).

pub(crate) const NONEXISTENT_UUID: &str = "00000000-0000-7000-8000-000000000000";

/// Explicit route → contract-test map. `(method, spec path, test fn in
/// this file)`. Every entry of the served spec's `paths` must appear
/// here (enforced by the coverage test); new routes must add both a
/// map entry and a real test. The test names must match the
/// `#[tokio::test]` functions below.
pub(crate) const CONTRACT_MAP: &[(&str, &str, &str)] = &[
    ("get", "/healthz", "healthz_contract"),
    ("get", "/readyz", "readyz_contract"),
    ("post", "/api/v1/auth/login", "login_contract"),
    ("post", "/api/v1/auth/logout", "logout_contract"),
    ("get", "/api/v1/auth/me", "me_contract"),
    ("get", "/api/v1/auth/tokens", "tokens_contract"),
    ("post", "/api/v1/auth/tokens", "tokens_contract"),
    ("delete", "/api/v1/auth/tokens/{id}", "tokens_contract"),
    (
        "post",
        "/api/v1/auth/tokens/{id}/regenerate",
        "tokens_contract",
    ),
    ("get", "/api/v1/collections", "collections_contract"),
    ("post", "/api/v1/collections", "collections_create_contract"),
    (
        "delete",
        "/api/v1/collections/{name}",
        "collections_delete_contract",
    ),
    ("post", "/api/v1/collections/{name}/scan", "scan_contract"),
    ("get", "/api/v1/books", "books_list_contract"),
    ("get", "/api/v1/books/{uuid}", "book_detail_contract"),
    ("patch", "/api/v1/books/{uuid}", "book_patch_contract"),
    ("get", "/api/v1/books/{uuid}/cover", "cover_contract"),
    (
        "get",
        "/api/v1/books/{uuid}/files/{file_id}/download",
        "download_contract",
    ),
    (
        "get",
        "/api/v1/books/{uuid}/files/{file_id}/content",
        "content_contract",
    ),
    ("get", "/api/v1/reader-config", "reader_config_contract"),
    ("get", "/api/v1/books/missing", "missing_contract"),
    ("get", "/api/v1/duplicates", "duplicates_contract"),
    ("get", "/api/v1/search", "search_contract"),
    ("get", "/api/v1/search/text", "search_text_contract"),
    ("get", "/api/v1/reading", "reading_contract"),
    ("get", "/api/v1/shelves", "shelves_contract"),
    ("post", "/api/v1/shelves", "shelves_contract"),
    ("get", "/api/v1/shelves/{uuid}", "shelves_contract"),
    ("delete", "/api/v1/shelves/{uuid}", "shelves_contract"),
    ("post", "/api/v1/shelves/{uuid}/books", "shelves_contract"),
    (
        "post",
        "/api/v1/shelves/{uuid}/books/batch",
        "shelf_books_batch_contract",
    ),
    (
        "delete",
        "/api/v1/shelves/{uuid}/books/{book_uuid}",
        "shelves_contract",
    ),
    ("post", "/api/v1/books/bulk-edit", "bulk_edit_contract"),
    ("post", "/api/v1/books/merge", "merge_contract"),
    ("post", "/api/v1/books/move", "move_contract"),
    ("post", "/api/v1/books/{uuid}/split", "split_contract"),
    (
        "get",
        "/api/v1/books/{uuid}/provider-candidates",
        "provider_candidates_contract",
    ),
    ("get", "/api/v1/books/{uuid}/progress", "progress_contract"),
    ("put", "/api/v1/books/{uuid}/progress", "progress_contract"),
    ("get", "/opds", "opds_navigation_contract"),
    ("get", "/opds/opensearch.xml", "opds_opensearch_contract"),
    (
        "get",
        "/opds/collections/{uuid}",
        "opds_acquisition_contract",
    ),
    ("get", "/api/v1/events", "events_contract"),
    ("get", "/api/v1/admin/users", "admin_users_contract"),
    ("post", "/api/v1/admin/users", "admin_users_contract"),
    (
        "patch",
        "/api/v1/admin/users/{username}",
        "admin_users_contract",
    ),
    (
        "post",
        "/api/v1/admin/users/{username}/password",
        "admin_users_contract",
    ),
    (
        "get",
        "/api/v1/admin/users/{username}/sessions",
        "admin_user_sessions_contract",
    ),
    (
        "delete",
        "/api/v1/admin/users/{username}/sessions/{prefix}",
        "admin_user_sessions_contract",
    ),
    ("get", "/api/v1/admin/jobs", "admin_jobs_contract"),
    ("get", "/api/v1/admin/jobs/{id}", "admin_jobs_contract"),
    (
        "post",
        "/api/v1/admin/jobs/{id}/cancel",
        "admin_jobs_contract",
    ),
    ("get", "/api/v1/admin/scans", "admin_scans_contract"),
    (
        "post",
        "/api/v1/admin/collections/{name}/scan-lock/release",
        "admin_scans_contract",
    ),
    ("post", "/api/v1/uploads", "uploads_contract"),
    ("get", "/api/v1/suggestions", "suggestions_contract"),
    (
        "post",
        "/api/v1/suggestions/refresh",
        "suggestions_contract",
    ),
    (
        "post",
        "/api/v1/suggestions/{id}/accept",
        "suggestions_contract",
    ),
    (
        "post",
        "/api/v1/suggestions/{id}/dismiss",
        "suggestions_contract",
    ),
];
