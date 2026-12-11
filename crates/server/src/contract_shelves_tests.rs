//! Shelves contract test.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn shelves_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Unauthenticated is 401 everywhere (spot-check GET list + POST).
    let (s, h, b) = get_with_cookie(fx.app.clone(), "/api/v1/shelves", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
    // Create: 201 ShelfDto-valid.
    let body = serde_json::json!({"name": "Favorites"}).to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/shelves",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_valid_response_body(&spec, "post", "/api/v1/shelves", status, &resp);
    let shelf: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    let shelf_uuid = shelf["uuid"].as_str().unwrap().to_string();
    assert_eq!(shelf["book_count"], 0);
    // List: 200 array ShelfDto-valid.
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/shelves", Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/shelves", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 1);
    // Detail: 200 ShelfDetailDto-valid, empty.
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/shelves/{uuid}", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["book_count"], 0);
    assert!(v["books"].as_array().unwrap().is_empty());
    // Add: 204, then detail shows the book.
    let body = serde_json::json!({"book_uuid": fx.alice_book_uuid}).to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/shelves/{shelf_uuid}/books"),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_declared_status(&spec, "post", "/api/v1/shelves/{uuid}/books", status);
    assert!(resp.is_empty());
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/shelves/{uuid}", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["book_count"], 1);
    assert_eq!(v["books"][0]["uuid"], fx.alice_book_uuid);
    assert_eq!(v["books"][0]["file_name"], "alice.epub");
    // Remove: 204. Delete: 204. Detail after: 404.
    let (status, _, _) = send(
        fx.app.clone(),
        "DELETE",
        &format!("/api/v1/shelves/{shelf_uuid}/books/{}", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_declared_status(
        &spec,
        "delete",
        "/api/v1/shelves/{uuid}/books/{book_uuid}",
        status,
    );
    let (status, _, resp) = send(
        fx.app.clone(),
        "DELETE",
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_declared_status(&spec, "delete", "/api/v1/shelves/{uuid}", status);
    assert!(resp.is_empty());
    let (s, h, b) = get_with_cookie(
        fx.app,
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_found");
}
