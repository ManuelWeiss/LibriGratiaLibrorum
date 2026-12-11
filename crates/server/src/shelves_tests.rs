//! Shelf isolation tests.

use axum::http::StatusCode;

use crate::test_matrix::matrix_fixture;
use crate::test_support::*;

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
