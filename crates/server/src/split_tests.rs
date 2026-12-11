//! Split behavior tests (app suite).

use axum::http::StatusCode;

use crate::test_extra::{book_id_by_uuid, detail_json, outbox_count, seed_state};
use crate::test_matrix::matrix_fixture;
use crate::test_support::*;

#[tokio::test]
async fn split_state_follows_the_file_and_shelves_stay() {
    let fx = matrix_fixture().await;
    let zebra_id = book_id_by_uuid(&fx.db, &fx.alice_zebra_uuid).await;
    // A second present file on the zebra book.
    let f2 = fx
        .db
        .insert_file(
            zebra_id,
            fx.alice_coll_id,
            "zebra-extra.epub",
            "zebra-extra.epub",
            "epub",
            10,
            1,
            "fp-merge-split-extra",
            None,
        )
        .await
        .unwrap();
    let f1_id: i64 = sqlx::query_scalar("SELECT id FROM book_files WHERE book_id = ? AND id != ?")
        .bind(zebra_id)
        .bind(f2.id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    // Shelf on the source (must stay with the source).
    let body = serde_json::json!({"name": "Split Shelf"}).to_string();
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
    let shelf_uuid = serde_json::from_slice::<serde_json::Value>(&b).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_string();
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
    // Per-user state: alice read f2 (uuid spelling), bob read f1
    // (id spelling), admin has no file reference (must stay).
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    let bob = fx.db.get_user_by_name("bob").await.unwrap();
    let admin = fx.db.get_user_by_name("admin").await.unwrap();
    let progress = serde_json::json!({"v": 1, "file_uuid": f2.uuid, "percent": 70}).to_string();
    seed_state(
        &fx.db,
        alice.id,
        zebra_id,
        4,
        &progress,
        "2026-06-01 00:00:00",
    )
    .await;
    let progress = serde_json::json!({"v": 1, "file_id": f1_id, "percent": 20}).to_string();
    seed_state(
        &fx.db,
        bob.id,
        zebra_id,
        2,
        &progress,
        "2026-06-01 00:00:00",
    )
    .await;
    seed_state(
        &fx.db,
        admin.id,
        zebra_id,
        5,
        r#"{"v":1,"percent":50}"#,
        "2026-06-01 00:00:00",
    )
    .await;
    // Split f2 into a new book.
    let body = serde_json::json!({"file_ids": [f2.id]}).to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/books/{}/split", fx.alice_zebra_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["source_uuid"], fx.alice_zebra_uuid);
    assert_eq!(v["file_ids"], serde_json::json!([f2.id]));
    let new_uuid = v["new_book_uuid"].as_str().unwrap().to_string();
    let new_id = book_id_by_uuid(&fx.db, &new_uuid).await;
    // Files partitioned; metadata copied (same title).
    let src = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
    let new_book = detail_json(fx.app.clone(), &new_uuid, &fx.alice_cookie).await;
    assert_eq!(src["files"].as_array().unwrap().len(), 1);
    assert_eq!(new_book["files"].as_array().unwrap().len(), 1);
    assert_eq!(new_book["title"], src["title"]);
    // Progress followed the file: alice (f2) moved, bob (f1) and
    // admin (no ref) stayed. Ratings travelled with their rows.
    let owner: i64 =
        sqlx::query_scalar("SELECT book_id FROM user_book_state WHERE user_id = ? AND rating = 4")
            .bind(alice.id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    assert_eq!(owner, new_id, "alice's f2 progress follows f2");
    let owner: i64 =
        sqlx::query_scalar("SELECT book_id FROM user_book_state WHERE user_id = ? AND rating = 2")
            .bind(bob.id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    assert_eq!(owner, zebra_id, "bob's f1 progress stays");
    let owner: i64 =
        sqlx::query_scalar("SELECT book_id FROM user_book_state WHERE user_id = ? AND rating = 5")
            .bind(admin.id)
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    assert_eq!(
        owner, zebra_id,
        "progress without a file reference stays (never guess)"
    );
    // Shelves stayed with the source (no new-book shelf row).
    let (s, _, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["book_count"], 1);
    assert_eq!(v["books"][0]["uuid"], fx.alice_zebra_uuid);
    let n: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM shelf_books sb
             JOIN shelves s ON s.id = sb.shelf_id
             WHERE s.uuid = ? AND sb.book_id = ?",
    )
    .bind(&shelf_uuid)
    .bind(new_id)
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    assert_eq!(n, 0, "the new book is not shelved");
    // Provenance + audit; repeat is 422 with no duplicate book.
    let prov: String = sqlx::query_scalar("SELECT provenance_json FROM books WHERE id = ?")
        .bind(new_id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let prov: serde_json::Value = serde_json::from_str(&prov).unwrap();
    assert_eq!(prov["split_from_uuid"], fx.alice_zebra_uuid);
    assert_eq!(outbox_count(&fx.db, "book.split").await, 1);
    let body = serde_json::json!({"file_ids": [f2.id]}).to_string();
    let (s, _, _) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/books/{}/split", fx.alice_zebra_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(outbox_count(&fx.db, "book.split").await, 1);
}
