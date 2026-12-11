//! Merge contract test.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn merge_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // A second alice book (alice-priv is write for alice) so the merge
    // has two distinct writable books. Same title, different languages;
    // updated_at is pinned so the conflict outcome is deterministic.
    let alice_coll_id: i64 =
        sqlx::query_scalar("SELECT id FROM collections WHERE name = 'alice-priv'")
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    let second = fx
        .db
        .insert_book(
            "Alice Zebra",
            "alice zebra",
            None,
            None,
            None,
            Some("fr"),
            None,
        )
        .await
        .unwrap();
    fx.db
        .insert_file(
            second.id,
            alice_coll_id,
            "alice2.epub",
            "alice2.epub",
            "epub",
            10,
            1,
            "fp-alice-second-merge",
            None,
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE books SET language = 'en', updated_at = '2026-01-01 00:00:00' WHERE id = ?",
    )
    .bind(fx.alice_book_id)
    .execute(fx.db.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE books SET updated_at = '2026-06-01 00:00:00' WHERE id = ?")
        .bind(second.id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    // Happy merge: default survivor is the first listed uuid; the
    // loser is newer, so its language wins (most-recent rule).
    let body = serde_json::json!({"book_uuids": [fx.alice_book_uuid, second.uuid]}).to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/merge",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "post", "/api/v1/books/merge", status, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["survivor_uuid"], fx.alice_book_uuid);
    assert_eq!(v["merged_from"], serde_json::json!([second.uuid]));
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["language"], "fr", "newer loser wins the conflict: {v}");
    // The loser is hidden: the plain detail 404.
    let (status, headers, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", second.uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let v = assert_problem(&spec, &headers, &body, status);
    assert_eq!(v["title"], "not_found");
    // Repeating the identical merge is the generic 422 (idempotency:
    // zero additional writes — the survivor keeps its merged state).
    let merge_body =
        serde_json::json!({"book_uuids": [fx.alice_book_uuid, second.uuid]}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/merge",
        Some(&fx.alice_cookie),
        None,
        Some(&merge_body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    // Cross-user merge is the same generic 422 (bob's book is invisible
    // to alice), and the survivor is untouched (zero writes, re-read).
    // NOTE: this needs a fresh writable book pair; the survivor above
    // is already merged, so rebuild one.
    let third = fx
        .db
        .insert_book(
            "Alice Third",
            "alice third",
            None,
            None,
            None,
            Some("en"),
            None,
        )
        .await
        .unwrap();
    fx.db
        .insert_file(
            third.id,
            alice_coll_id,
            "alice3.epub",
            "alice3.epub",
            "epub",
            10,
            1,
            "fp-alice-third-merge",
            None,
        )
        .await
        .unwrap();
    let body = serde_json::json!({"book_uuids": [third.uuid, fx.bob_book_uuid]}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/merge",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", third.uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["language"], "en", "rejected merge wrote nothing: {v}");
    // Shape limits are 400.
    for bad in [
        serde_json::json!({"book_uuids": []}).to_string(),
        serde_json::json!({"book_uuids": [fx.alice_book_uuid]}).to_string(),
        serde_json::json!({"book_uuids": vec![fx.alice_book_uuid.clone(); 21]}).to_string(),
        serde_json::json!({"book_uuids": [fx.alice_book_uuid, third.uuid], "into": fx.bob_book_uuid}).to_string(),
    ] {
        let (s, h, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/merge",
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
    let body = serde_json::json!({"book_uuids": [fx.alice_book_uuid, third.uuid]}).to_string();
    let (s, h, b) = send(
        fx.app,
        "POST",
        "/api/v1/books/merge",
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}
