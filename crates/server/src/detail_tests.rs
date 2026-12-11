//! Book detail tests.

use axum::http::StatusCode;

use crate::test_files::file_fixture;
use crate::test_support::*;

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
