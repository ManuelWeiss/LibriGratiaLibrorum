//! Continue Reading contract tests (Phase 6, `/api/v1/reading`).

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn reading_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Unauthenticated: declared 401.
    let (status, headers, body) = get_with_cookie(fx.app.clone(), "/api/v1/reading", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &headers, &body, status);
    // Empty rail: 200 ReadingResponse-valid.
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/reading", Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/reading", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 0);
    assert!(v["items"].as_array().unwrap().is_empty());
    // A stored position puts the book on the rail.
    let put_body = serde_json::json!({"percent": 42.5, "rating": 8}).to_string();
    let (status, _, _) = send(
        fx.app.clone(),
        "PUT",
        &format!("/api/v1/books/{}/progress", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&put_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/reading", Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/reading", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"][0]["uuid"], fx.alice_book_uuid);
    assert_eq!(v["items"][0]["progress_percent"], 42.5);
    assert_eq!(v["items"][0]["user_rating"], 8);
    // Bob (who cannot see Alice's book) gets the empty rail.
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/reading", Some(&fx.bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 0);
    // Finished (100) leaves the rail.
    let put_body = serde_json::json!({"percent": 100}).to_string();
    let (status, _, _) = send(
        fx.app.clone(),
        "PUT",
        &format!("/api/v1/books/{}/progress", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&put_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/reading", Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 0);
}
