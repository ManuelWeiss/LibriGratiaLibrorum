//! Merge authz tests (app suite).

use axum::http::StatusCode;

use crate::test_build::patch_book;
use crate::test_extra::{book_id_by_uuid, detail_json, outbox_count, seed_token};
use crate::test_matrix::matrix_fixture;
use crate::test_support::*;

#[tokio::test]
async fn merge_authz_zero_writes_and_survivor_selection() {
    let fx = matrix_fixture().await;
    let zebra_id = book_id_by_uuid(&fx.db, &fx.alice_zebra_uuid).await;
    // Pin distinct languages + recency (zebra newer, loser-older
    // is the locked holder for the title below).
    let (s, _) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({"language": "en"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = patch_book(
        fx.app.clone(),
        &fx.alice_second_uuid,
        &fx.alice_cookie,
        serde_json::json!({"language": "fr"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    sqlx::query("UPDATE books SET updated_at = '2026-06-01 00:00:00' WHERE id = ?")
        .bind(zebra_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE books SET updated_at = '2026-01-01 00:00:00' WHERE id = ?")
        .bind(fx.alice_second_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    // Cross-user merge (alice + bob's invisible book) is the
    // generic 422 — byte-identical to the nonexistent mix — and
    // writes nothing (re-read proves it).
    let body =
        serde_json::json!({"book_uuids": [fx.alice_zebra_uuid, fx.bob_zebra_uuid]}).to_string();
    let (s1, _, b1) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/merge",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s1, StatusCode::UNPROCESSABLE_ENTITY);
    let v: serde_json::Value = serde_json::from_slice(&b1).unwrap();
    assert_eq!(v["title"], "not_editable");
    let body2 =
        serde_json::json!({"book_uuids": [fx.alice_zebra_uuid, NONEXISTENT_UUID]}).to_string();
    let (s2, _, b2) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/merge",
        Some(&fx.alice_cookie),
        None,
        Some(&body2),
    )
    .await;
    assert_eq!(s2, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(b1, b2, "invisible and nonexistent mixes are identical");
    let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
    assert_eq!(v["language"], "en", "rejected merge wrote nothing");
    assert_eq!(outbox_count(&fx.db, "book.merged").await, 0);
    // Bob merging alice's invisible book is the same generic 422.
    let body =
        serde_json::json!({"book_uuids": [fx.bob_zebra_uuid, fx.alice_zebra_uuid]}).to_string();
    let (s, _, _) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/merge",
        Some(&fx.bob_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    // Read-only collections do not suffice (bob has read only).
    // Bob's two duplicate-group books are both visible to him.
    let bob_dups: Vec<String> =
        sqlx::query_scalar("SELECT uuid FROM books WHERE title LIKE 'Bob Dup%' ORDER BY id")
            .fetch_all(fx.db.pool())
            .await
            .unwrap();
    assert_eq!(bob_dups.len(), 2);
    let body = serde_json::json!({"book_uuids": bob_dups}).to_string();
    let (s, _, _) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/merge",
        Some(&fx.bob_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::UNPROCESSABLE_ENTITY,
        "read-only is not writable"
    );
    // Survivor selection + locked-wins: lock the loser's title
    // (zebra, older than the survivor second? No — zebra is newer
    // here; locking makes *its* title win over the survivor's).
    // `into` picks the second book as survivor.
    sqlx::query("UPDATE books SET metadata_locked_json = '[\"title\"]' WHERE id = ?")
        .bind(zebra_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    let body = serde_json::json!({"book_uuids": [fx.alice_zebra_uuid, fx.alice_second_uuid], "into": fx.alice_second_uuid}).to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/merge",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["survivor_uuid"], fx.alice_second_uuid);
    assert_eq!(v["merged_from"], serde_json::json!([fx.alice_zebra_uuid]));
    let v = detail_json(fx.app.clone(), &fx.alice_second_uuid, &fx.alice_cookie).await;
    // Locked loser title beat the (unlocked) survivor title despite
    // the survivor choice; unlocked language follows recency
    // (zebra is newer, so `en` wins).
    assert_eq!(v["title"], "Alice Zebra");
    assert_eq!(v["language"], "en");
    // The survivor inherited the lock: title is now uneditable.
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_second_uuid,
        &fx.alice_cookie,
        serde_json::json!({"title": "New Title"}),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["title"], "locked_field");
    // Limits are 400 (shape checks precede authz, so these hold
    // even though one participant is now hidden).
    for body in [
            serde_json::json!({"book_uuids": []}).to_string(),
            serde_json::json!({"book_uuids": [fx.alice_second_uuid]}).to_string(),
            serde_json::json!({"book_uuids": vec![fx.alice_second_uuid.clone(); 21]}).to_string(),
            serde_json::json!({"book_uuids": [fx.alice_second_uuid, fx.bob_zebra_uuid], "into": fx.alice_zebra_uuid}).to_string(),
        ] {
            let (s, _, _) = send(
                fx.app.clone(), "POST", "/api/v1/books/merge",
                Some(&fx.alice_cookie), None, Some(&body),
            )
            .await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
        }
    // Unauthenticated is 401; a read-scoped token fails the same way.
    let body =
        serde_json::json!({"book_uuids": [fx.alice_second_uuid, fx.bob_zebra_uuid]}).to_string();
    let (s, _, _) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/merge",
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    let (_r, read_token) = seed_token(&fx.db, alice.id, r#"["read"]"#, None).await;
    let (s, _, _) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/merge",
        None,
        Some(&read_token),
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}
