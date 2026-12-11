//! Split contract test.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn split_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Give alice's book a second present file so a split leaves one.
    let alice_coll_id: i64 =
        sqlx::query_scalar("SELECT id FROM collections WHERE name = 'alice-priv'")
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    let second_file = fx
        .db
        .insert_file(
            fx.alice_book_id,
            alice_coll_id,
            "alice-extra.epub",
            "alice-extra.epub",
            "epub",
            10,
            1,
            "fp-alice-extra",
            None,
        )
        .await
        .unwrap();
    // Happy split: 200 with the new book uuid (not 204 — the caller
    // needs the new identity without an extra read).
    let body = serde_json::json!({"file_ids": [second_file.id]}).to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/books/{}/split", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "post", "/api/v1/books/{uuid}/split", status, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["source_uuid"], fx.alice_book_uuid);
    assert_ne!(v["new_book_uuid"], fx.alice_book_uuid);
    assert_eq!(v["file_ids"], serde_json::json!([second_file.id]));
    let new_uuid = v["new_book_uuid"].as_str().unwrap().to_string();
    // The new book is readable and the source now holds one file.
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{new_uuid}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["files"].as_array().unwrap().len(), 1);
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["files"].as_array().unwrap().len(), 1);
    // Splitting the last remaining file is 422 (must leave one).
    let body = serde_json::json!({"file_ids": [fx.alice_file_id]}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/books/{}/split", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    // Cross-user split is the same generic 422 (bob's book is invisible
    // to alice). Bob's book gets a second file so the remaining-file
    // rule cannot mask the authz failure.
    let bob_coll_id: i64 = sqlx::query_scalar("SELECT id FROM collections WHERE name = 'bob-priv'")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let bob_book_id: i64 = sqlx::query_scalar("SELECT id FROM books WHERE uuid = ?")
        .bind(&fx.bob_book_uuid)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let bob_second = fx
        .db
        .insert_file(
            bob_book_id,
            bob_coll_id,
            "bob-extra.epub",
            "bob-extra.epub",
            "epub",
            10,
            1,
            "fp-bob-extra",
            None,
        )
        .await
        .unwrap();
    let body = serde_json::json!({"file_ids": [bob_second.id]}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/books/{}/split", fx.bob_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    // Unknown file id is the same generic 422 (no oracle).
    let body = serde_json::json!({"file_ids": [999999]}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/books/{}/split", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    // Empty list is 400; unauthenticated is 401.
    let body = serde_json::json!({"file_ids": []}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/books/{}/split", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
    let body = serde_json::json!({"file_ids": [second_file.id]}).to_string();
    let (s, h, b) = send(
        fx.app,
        "POST",
        &format!("/api/v1/books/{}/split", fx.alice_book_uuid),
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}
