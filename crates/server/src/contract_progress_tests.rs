//! Progress-sync contract tests (Phase 4 §12 item 2).

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn progress_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Empty GET: 200 ProgressDto-valid, every optional field null.
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}/progress", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/books/{uuid}/progress", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["book_uuid"], fx.alice_book_uuid);
    assert_eq!(v["percent"], serde_json::Value::Null);
    // PUT: 200 ProgressDto-valid with the stored values.
    let put_body = serde_json::json!({"percent": 42.5, "rating": 8}).to_string();
    let (status, _, body) = send(
        fx.app.clone(),
        "PUT",
        &format!("/api/v1/books/{}/progress", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&put_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "put", "/api/v1/books/{uuid}/progress", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["percent"], 42.5);
    assert_eq!(v["rating"], 8);
    // Invalid percent: declared 400 problem+json.
    let (status, headers, body) = send(
        fx.app.clone(),
        "PUT",
        &format!("/api/v1/books/{}/progress", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(r#"{"percent":150}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &headers, &body, status);
    assert_eq!(v["title"], "invalid_input");
    // Unauthenticated GET and PUT are declared 401s.
    let (status, headers, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}/progress", fx.alice_book_uuid),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &headers, &body, status);
    let (status, headers, body) = send(
        fx.app.clone(),
        "PUT",
        &format!("/api/v1/books/{}/progress", fx.alice_book_uuid),
        None,
        None,
        Some(r#"{"percent":1}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &headers, &body, status);
    // Invisible book is the identical 404.
    let (status, headers, body) = get_with_cookie(
        fx.app,
        &format!("/api/v1/books/{}/progress", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let v = assert_problem(&spec, &headers, &body, status);
    assert_eq!(v["title"], "not_found");
}
