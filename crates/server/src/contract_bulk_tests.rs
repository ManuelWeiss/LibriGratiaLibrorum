//! Bulk-edit contract test.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_map::NONEXISTENT_UUID;
use crate::contract_spec::*;

#[tokio::test]
async fn bulk_edit_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Alice owns her book with write: happy batch 200 BulkEditResponse.
    let body = serde_json::json!({
        "uuids": [fx.alice_book_uuid],
        "patch": {"language": "fr"}
    })
    .to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "post", "/api/v1/books/bulk-edit", status, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["updated"], 1);
    assert_eq!(v["uuids"][0], fx.alice_book_uuid);
    // Bulk relation patch lands on every book (verified via detail
    // re-read, since the batch response carries counts only).
    let body = serde_json::json!({
        "uuids": [fx.alice_book_uuid],
        "patch": {"authors": ["Bulk Author"], "tags": ["bulk-contract-tag"], "identifiers": {"isbn": "978-bulk-1"}}
    })
    .to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "post", "/api/v1/books/bulk-edit", status, &resp);
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/books/{uuid}", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["authors"], "Bulk Author");
    assert_eq!(v["tags"], serde_json::json!(["bulk-contract-tag"]));
    assert_eq!(v["identifiers"]["isbn"], "978-bulk-1");
    // Any not-editable book rejects the whole batch (422, generic —
    // no uuid oracle). Deep identity is in the authz test.
    let body = serde_json::json!({
        "uuids": [fx.alice_book_uuid, fx.bob_book_uuid],
        "patch": {"language": "de"}
    })
    .to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    // Size/shape limits are 400.
    for bad in [
        serde_json::json!({"uuids": [], "patch": {"language": "de"}}).to_string(),
        serde_json::json!({"uuids": vec![NONEXISTENT_UUID; 101], "patch": {"language": "de"}})
            .to_string(),
    ] {
        let (s, h, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/bulk-edit",
            Some(&fx.alice_cookie),
            None,
            Some(&bad),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_input");
    }
    // Unauthenticated is 401.
    let body = serde_json::json!({
        "uuids": [fx.alice_book_uuid],
        "patch": {"language": "fr"}
    })
    .to_string();
    let (s, h, b) = send(
        fx.app,
        "POST",
        "/api/v1/books/bulk-edit",
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}
