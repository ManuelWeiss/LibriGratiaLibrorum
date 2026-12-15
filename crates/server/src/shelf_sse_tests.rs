//! Shelf SSE: mutations land `shelf.*` outbox events atomically, the
//! owner receives them, and no other subscriber (including an admin)
//! does.

use axum::http::StatusCode;

use crate::events_filter::filtered_payload;
use crate::test_build::read_sse;
use crate::test_extra::{add_to_shelf, delete_expect, outbox_count, outbox_max};
use crate::test_matrix::matrix_fixture;
use crate::test_support::{cookie_from, get_with_cookie, login_ok, send};

#[tokio::test]
async fn shelf_lifecycle_events_reach_only_the_owner() {
    let fx = matrix_fixture().await;
    let before = outbox_max(&fx.db).await;

    // Create → one `shelf.created` row.
    let body = serde_json::json!({"name": "SSE Shelf"}).to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/shelves",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let shelf = serde_json::from_slice::<serde_json::Value>(&b).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(outbox_count(&fx.db, "shelf.created").await, 1);

    // Single add → one `shelf.book_added`.
    let (s, _) = add_to_shelf(
        fx.app.clone(),
        &shelf,
        Some(&fx.alice_cookie),
        &fx.alice_zebra_uuid,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(outbox_count(&fx.db, "shelf.book_added").await, 1);

    // Batch add → one more `shelf.book_added` for the new book.
    let body = serde_json::json!({"book_uuids": [fx.alice_second_uuid]}).to_string();
    let (s, _, _) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/shelves/{shelf}/books/batch"),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(outbox_count(&fx.db, "shelf.book_added").await, 2);

    // Idempotent re-add mutates nothing, so it emits nothing.
    let (s, _) = add_to_shelf(
        fx.app.clone(),
        &shelf,
        Some(&fx.alice_cookie),
        &fx.alice_zebra_uuid,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(outbox_count(&fx.db, "shelf.book_added").await, 2);

    // Remove → one `shelf.book_removed`; re-removing an absent book
    // still succeeds but emits nothing.
    delete_expect(
        fx.app.clone(),
        &format!("/api/v1/shelves/{shelf}/books/{}", fx.alice_second_uuid),
        Some(&fx.alice_cookie),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(outbox_count(&fx.db, "shelf.book_removed").await, 1);
    delete_expect(
        fx.app.clone(),
        &format!("/api/v1/shelves/{shelf}/books/{}", fx.alice_second_uuid),
        Some(&fx.alice_cookie),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(outbox_count(&fx.db, "shelf.book_removed").await, 1);

    // Delete → one `shelf.removed`.
    delete_expect(
        fx.app.clone(),
        &format!("/api/v1/shelves/{shelf}"),
        Some(&fx.alice_cookie),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(outbox_count(&fx.db, "shelf.removed").await, 1);

    // The owner replays the whole lifecycle.
    let (s, _, text) = read_sse(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        Some(before),
        std::time::Duration::from_millis(2000),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    for topic in [
        "shelf.created",
        "shelf.book_added",
        "shelf.book_removed",
        "shelf.removed",
    ] {
        assert!(text.contains(topic), "owner must see {topic}: {text}");
    }
    assert!(
        text.contains(&shelf),
        "owner must see the shelf uuid: {text}"
    );
    assert!(
        text.contains(&fx.alice_zebra_uuid),
        "owner must see the added book uuid: {text}"
    );

    // Neither the other user nor an admin (never widened into another
    // user's shelves — same rule as the REST reads) receives any frame.
    let (ah, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&ah);
    for cookie in [&fx.bob_cookie, &admin_cookie] {
        let (s, _, text) = read_sse(
            fx.app.clone(),
            Some(cookie),
            Some(before),
            std::time::Duration::from_millis(1500),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            !text.contains("shelf."),
            "non-owner must see no shelf event: {text}"
        );
        assert!(
            !text.contains(&shelf),
            "non-owner must see no shelf uuid: {text}"
        );
    }
}

#[tokio::test]
async fn shelf_batch_rejection_emits_nothing() {
    let fx = matrix_fixture().await;
    let body = serde_json::json!({"name": "Batch Shelf"}).to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/shelves",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let shelf = serde_json::from_slice::<serde_json::Value>(&b).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_string();

    // One invisible book rejects the whole batch (generic 422, zero
    // writes) — so the `shelf.book_added` events from the visible
    // prefix and the inserts themselves roll back with the tx.
    let body =
        serde_json::json!({"book_uuids": [fx.alice_zebra_uuid, fx.bob_zebra_uuid]}).to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/shelves/{shelf}/books/batch"),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "not_addable");
    assert_eq!(outbox_count(&fx.db, "shelf.book_added").await, 0);
    let (s, _, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/shelves/{shelf}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["book_count"], 0);

    // A foreign shelf is the identical 404 and emits nothing either.
    let body = serde_json::json!({"book_uuids": [fx.bob_zebra_uuid]}).to_string();
    let (s, _, _) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/shelves/{shelf}/books/batch"),
        Some(&fx.bob_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(outbox_count(&fx.db, "shelf.book_added").await, 0);
}

#[tokio::test]
async fn shelf_filter_is_owner_only_and_fail_closed() {
    let fx = matrix_fixture().await;
    let payload = serde_json::json!({
        "shelf_uuid": "shelf-uuid",
        "shelf_name": "Shelf",
        "book_uuid": "book-uuid",
        "owner_user_id": 7,
    })
    .to_string();
    // All five shelf topics follow the same owner-only rule.
    for topic in [
        "shelf.created",
        "shelf.renamed",
        "shelf.removed",
        "shelf.book_added",
        "shelf.book_removed",
    ] {
        assert!(
            filtered_payload(&fx.db, 7, false, topic, &payload)
                .await
                .is_some(),
            "owner receives {topic}"
        );
        assert!(
            filtered_payload(&fx.db, 8, false, topic, &payload)
                .await
                .is_none(),
            "non-owner suppressed for {topic}"
        );
        assert!(
            filtered_payload(&fx.db, 8, true, topic, &payload)
                .await
                .is_none(),
            "admin does not widen into other shelves ({topic})"
        );
    }
    // Fail closed: no owner id, or a malformed one, suppresses.
    assert!(
        filtered_payload(&fx.db, 7, false, "shelf.removed", "{}")
            .await
            .is_none()
    );
    assert!(
        filtered_payload(
            &fx.db,
            7,
            false,
            "shelf.created",
            "{\"owner_user_id\": \"x\"}"
        )
        .await
        .is_none()
    );
}
