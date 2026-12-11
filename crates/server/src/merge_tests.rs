//! Merge conflict-resolution tests (app suite).

use axum::http::StatusCode;

use crate::test_build::patch_book;
use crate::test_extra::{
    book_id_by_uuid, detail_json, make_shelf, outbox_count, pin_updated_at, seed_state,
};
use crate::test_matrix::matrix_fixture;
use crate::test_support::*;

#[tokio::test]
async fn merge_applies_conflict_shelf_and_progress_rules() {
    let fx = matrix_fixture().await;
    let zebra_id = book_id_by_uuid(&fx.db, &fx.alice_zebra_uuid).await;
    // Distinct relations + scalars on each book (PATCH, then pin
    // updated_at so most-recent is deterministic: second is newer).
    let (s, _) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({"language": "en", "description": "zebra desc",
                "authors": ["Zebra Author"], "tags": ["zebra-tag"],
                "identifiers": {"isbn": "111", "lccn": "zebra-lccn"}}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = patch_book(
        fx.app.clone(),
        &fx.alice_second_uuid,
        &fx.alice_cookie,
        serde_json::json!({"language": "fr", "description": "second desc",
                "authors": ["Second Author"], "tags": ["second-tag"],
                "identifiers": {"isbn": "222", "lccn": "second-lccn"}}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    pin_updated_at(&fx.db, zebra_id, "2026-01-01 00:00:00").await;
    pin_updated_at(&fx.db, fx.alice_second_id, "2026-06-01 00:00:00").await;
    // Shelves: one per book (union must put the survivor on both).
    let shelf_a = make_shelf(
        fx.app.clone(),
        &fx.alice_cookie,
        "Shelf A",
        &fx.alice_zebra_uuid,
    )
    .await;
    let shelf_b = make_shelf(
        fx.app.clone(),
        &fx.alice_cookie,
        "Shelf B",
        &fx.alice_second_uuid,
    )
    .await;
    // Per-user state: alice has an older row on the survivor and a
    // newer row on the loser; bob has only a row on the survivor.
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    let bob = fx.db.get_user_by_name("bob").await.unwrap();
    seed_state(
        &fx.db,
        alice.id,
        zebra_id,
        3,
        r#"{"v":1,"percent":10}"#,
        "2026-01-01 00:00:00",
    )
    .await;
    seed_state(
        &fx.db,
        alice.id,
        fx.alice_second_id,
        5,
        r#"{"v":1,"percent":90}"#,
        "2026-06-01 00:00:00",
    )
    .await;
    seed_state(
        &fx.db,
        bob.id,
        zebra_id,
        4,
        r#"{"v":1,"percent":30}"#,
        "2026-02-01 00:00:00",
    )
    .await;
    // Bob's older row on the loser loses to his survivor row and
    // must remain on the (hidden) loser as provenance.
    seed_state(
        &fx.db,
        bob.id,
        fx.alice_second_id,
        1,
        r#"{"v":1,"percent":5}"#,
        "2025-01-01 00:00:00",
    )
    .await;
    // Merge, default survivor = first listed.
    let body =
        serde_json::json!({"book_uuids": [fx.alice_zebra_uuid, fx.alice_second_uuid]}).to_string();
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
    assert_eq!(v["survivor_uuid"], fx.alice_zebra_uuid);
    assert_eq!(v["merged_from"], serde_json::json!([fx.alice_second_uuid]));
    // Conflict outcomes: the newer loser wins title/language/
    // description; relations are unioned; identifiers most-recent
    // per scheme; files unioned.
    let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
    assert_eq!(v["title"], "Alice Second");
    assert_eq!(v["title_sort"], "alice second");
    assert_eq!(v["language"], "fr");
    assert_eq!(v["files"].as_array().unwrap().len(), 2);
    assert_eq!(v["authors"], "Zebra Author, Second Author");
    assert_eq!(v["tags"], serde_json::json!(["second-tag", "zebra-tag"]));
    assert_eq!(v["identifiers"]["isbn"], "222");
    assert_eq!(v["identifiers"]["lccn"], "second-lccn");
    // Description is not on the detail DTO; verify via the row.
    let desc: Option<String> = sqlx::query_scalar("SELECT description FROM books WHERE id = ?")
        .bind(zebra_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(desc.as_deref(), Some("second desc"));
    // Loser hidden; both shelves now hold the survivor.
    let (s, _, _) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_second_uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "loser is hidden (plain 404)");
    for shelf in [&shelf_a, &shelf_b] {
        let (s, _, b) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/shelves/{shelf}"),
            Some(&fx.alice_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["book_count"], 1);
        assert_eq!(v["books"][0]["uuid"], fx.alice_zebra_uuid);
    }
    // Progress: alice's newer row won; bob's row followed (it was
    // already on the survivor). The losing row stays on the hidden
    // loser (provenance, verified below).
    let (rating, progress): (Option<i64>, Option<String>) = sqlx::query_as(
        "SELECT rating, progress_json FROM user_book_state
                             WHERE user_id = ? AND book_id = ?",
    )
    .bind(alice.id)
    .bind(zebra_id)
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(rating, Some(5));
    assert_eq!(progress.as_deref(), Some(r#"{"v":1,"percent":90}"#));
    let bob_rating: Option<i64> = sqlx::query_scalar(
        "SELECT rating FROM user_book_state
                                 WHERE user_id = ? AND book_id = ?",
    )
    .bind(bob.id)
    .bind(zebra_id)
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(bob_rating, Some(4));
    // The winner row moved off the loser; the losing row stayed.
    let alice_loser: Option<i64> = sqlx::query_scalar(
        "SELECT rating FROM user_book_state
                                 WHERE user_id = ? AND book_id = ?",
    )
    .bind(alice.id)
    .bind(fx.alice_second_id)
    .fetch_optional(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(alice_loser, None, "winner row moved off the loser");
    let bob_loser: Option<i64> = sqlx::query_scalar(
        "SELECT rating FROM user_book_state
                                 WHERE user_id = ? AND book_id = ?",
    )
    .bind(bob.id)
    .bind(fx.alice_second_id)
    .fetch_optional(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(bob_loser, Some(1), "losing row stays on the hidden loser");
    // Provenance + audit.
    let prov: String = sqlx::query_scalar("SELECT provenance_json FROM books WHERE id = ?")
        .bind(zebra_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let prov: serde_json::Value = serde_json::from_str(&prov).unwrap();
    assert_eq!(
        prov["merged_from"],
        serde_json::json!([fx.alice_second_uuid])
    );
    let loser_prov: String = sqlx::query_scalar("SELECT provenance_json FROM books WHERE id = ?")
        .bind(fx.alice_second_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let loser_prov: serde_json::Value = serde_json::from_str(&loser_prov).unwrap();
    assert_eq!(loser_prov["merged_into_uuid"], fx.alice_zebra_uuid);
    let hidden: i64 = sqlx::query_scalar("SELECT hidden FROM books WHERE id = ?")
        .bind(fx.alice_second_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(hidden, 1);
    assert_eq!(outbox_count(&fx.db, "book.merged").await, 1);
    let payload: String = sqlx::query_scalar(
        "SELECT payload_json FROM outbox WHERE topic = 'book.merged' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    assert!(payload.contains(&fx.alice_zebra_uuid), "{payload}");
    // Repeat is the generic 422 with no second audit row.
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/merge",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "not_editable");
    assert_eq!(outbox_count(&fx.db, "book.merged").await, 1);
}
