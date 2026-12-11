//! Health/readyz/spec contract tests.

use axum::http::StatusCode;

use crate::app::build_router;
use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;
use crate::doc::ApiDoc;
use crate::state::AppState;
use utoipa::OpenApi;

#[tokio::test]
async fn healthz_contract() {
    let (_dir, app) = temp_app();
    let spec = served_spec(app.clone()).await;
    let (status, headers, body) = get(app, "/healthz").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type(&headers).as_deref(), Some("application/json"));
    assert_valid_response_body(&spec, "get", "/healthz", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["status"], "ok");
    assert_security_headers(&headers);
}

#[tokio::test]
async fn readyz_contract() {
    // Ready: real db on disk → 200 Health (schema-valid).
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("db.sqlite");
    let db = lgl_storage::Db::open(&db_path).await.unwrap();
    db.checkpoint().await.unwrap();
    drop(db);
    let app = build_router(AppState::new(dir.path().to_path_buf()));
    let spec = served_spec(app.clone()).await;
    let (status, _, body) = get(app, "/readyz").await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/readyz", status, &body);
    // Not ready: no db → 503 ProblemDetails (schema-valid).
    let (_dir, app) = temp_app();
    let spec = served_spec(app.clone()).await;
    let (status, headers, body) = get(app, "/readyz").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let v = assert_problem(&spec, &headers, &body, status);
    assert_eq!(v["title"], "database_unavailable");
}

#[tokio::test]
async fn openapi_spec_contract() {
    let (_dir, app) = temp_app();
    let spec = served_spec(app.clone()).await;
    // The served spec is itself a well-formed OpenAPI 3.1 document
    // whose every operation has an operationId and responses.
    assert!(
        spec["info"]["title"]
            .as_str()
            .is_some_and(|t| t.contains("Libri")),
        "info.title: {:?}",
        spec["info"]
    );
    let paths = spec["paths"].as_object().unwrap();
    assert!(!paths.is_empty());
    for (path, item) in paths {
        for (method, op) in item.as_object().unwrap() {
            if !["get", "post", "put", "patch", "delete", "head", "options"]
                .contains(&method.as_str())
            {
                continue;
            }
            assert!(
                op.get("operationId").is_some(),
                "operationId for {method} {path}"
            );
            assert!(
                op["responses"].as_object().is_some_and(|r| !r.is_empty()),
                "responses for {method} {path}"
            );
        }
    }
    // Served spec == ApiDoc render (locks the handler to the
    // documented derive; the raw bytes are served from ApiDoc).
    let rendered: serde_json::Value =
        serde_json::from_str(&ApiDoc::openapi().to_json().unwrap()).unwrap();
    assert_eq!(
        spec, rendered,
        "served /openapi.json must equal ApiDoc::openapi()"
    );
}
