//! Health / readiness / spec / fallback tests.

use axum::http::StatusCode;

use crate::app::build_router;
use crate::state::AppState;
use crate::test_support::*;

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
