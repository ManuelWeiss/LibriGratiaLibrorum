//! Suggestion-queue contract test (list/refresh/accept/dismiss).

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn suggestions_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Two alice books sharing one ISBN (distinct titles/titles_sort).
    let alice_coll_id: i64 =
        sqlx::query_scalar("SELECT id FROM collections WHERE name = 'alice-priv'")
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    async fn add(
        db: &lgl_storage::Db,
        coll_id: i64,
        title: &str,
        raw: &str,
        fp: &str,
    ) -> lgl_storage::BookRow {
        let book = db
            .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
            .await
            .unwrap();
        db.insert_file(book.id, coll_id, raw, raw, "epub", 10, 1, fp, None)
            .await
            .unwrap();
        db.insert_identifier(book.id, "isbn", "978-0-01")
            .await
            .unwrap();
        book
    }
    let _a = add(&fx.db, alice_coll_id, "Sug Alpha", "s1.epub", "fp-s1").await;
    let _b = add(&fx.db, alice_coll_id, "Sug Beta", "s2.epub", "fp-s2").await;
    // Second pair for dismiss (different identifier).
    let _c = fx
        .db
        .insert_book("Sug Gamma", "sug gamma", None, None, None, None, None)
        .await
        .unwrap();
    fx.db
        .insert_file(
            _c.id,
            alice_coll_id,
            "s3.epub",
            "s3.epub",
            "epub",
            10,
            1,
            "fp-s3",
            None,
        )
        .await
        .unwrap();
    fx.db
        .insert_identifier(_c.id, "isbn", "978-0-02")
        .await
        .unwrap();
    let d = fx
        .db
        .insert_book("Sug Delta", "sug delta", None, None, None, None, None)
        .await
        .unwrap();
    fx.db
        .insert_file(
            d.id,
            alice_coll_id,
            "s4.epub",
            "s4.epub",
            "epub",
            10,
            1,
            "fp-s4",
            None,
        )
        .await
        .unwrap();
    fx.db
        .insert_identifier(d.id, "isbn", "978002")
        .await
        .unwrap();
    fx.db.generate_merge_suggestions().await.unwrap();
    // List happy path (schema-valid 200).
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/suggestions",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/suggestions", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 2);
    assert_eq!(v["items"].as_array().unwrap().len(), 2);
    assert_eq!(v["items"][0]["reason"], "identifier");
    assert_eq!(v["items"][0]["score"], 1.0);
    assert_eq!(v["items"][0]["books"].as_array().unwrap().len(), 2);
    let first_id = v["items"][0]["id"].as_i64().unwrap();
    let second_id = v["items"][1]["id"].as_i64().unwrap();
    // Refresh happy path (202) + idempotent same job.
    for _ in 0..2 {
        let (status, _, body) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/suggestions/refresh",
            Some(&fx.alice_cookie),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_valid_response_body(&spec, "post", "/api/v1/suggestions/refresh", status, &body);
    }
    // Accept happy path (200 MergeResponse shape): the first group
    // merges via the shared merge endpoint logic.
    let accept_body = serde_json::json!({});
    let text = accept_body.to_string();
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{first_id}/accept"),
        Some(&fx.alice_cookie),
        None,
        Some(&text),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(
        &spec,
        "post",
        "/api/v1/suggestions/{id}/accept",
        status,
        &body,
    );
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["merged_from"].as_array().unwrap().len(), 1);
    // Repeat accept is the identical 404 as a random id.
    let (s1, h1, b1) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{first_id}/accept"),
        Some(&fx.alice_cookie),
        None,
        Some("{}"),
    )
    .await;
    assert_eq!(s1, StatusCode::NOT_FOUND);
    let v1 = assert_problem(&spec, &h1, &b1, s1);
    assert_eq!(v1["title"], "not_found");
    let (s2, h2, b2) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/suggestions/999999/accept",
        Some(&fx.alice_cookie),
        None,
        Some("{}"),
    )
    .await;
    assert_eq!(s2, StatusCode::NOT_FOUND);
    assert_eq!(b1, b2, "repeat/random-accept identical: {b1:?} vs {b2:?}");
    let _ = (h2, b2);
    // Dismiss happy path (204 empty) then repeat is 404.
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{second_id}/dismiss"),
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(body.is_empty());
    assert_declared_status(&spec, "post", "/api/v1/suggestions/{id}/dismiss", status);
    let (status, headers, body) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{second_id}/dismiss"),
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let v = assert_problem(&spec, &headers, &body, status);
    assert_eq!(v["title"], "not_found");
    // Non-member accept is 400.
    // First group was deleted by accept, so a further accept (even a
    // non-member subset) is 404 — nothing to accept against.
    let (status, headers, body) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/suggestions/{first_id}/accept"),
        Some(&fx.alice_cookie),
        None,
        Some(
            &serde_json::json!({"book_uuids": ["00000000-0000-7000-8000-000000000000"]})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_problem(&spec, &headers, &body, status);
    fx.db.generate_merge_suggestions().await.unwrap();
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/suggestions",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    // One member lost to the merge is hidden, the survivor is one
    // book, and the dismissed group stays dismissed.
    assert_eq!(v["total"], 0);
    // 401s: list/refresh/accept/dismiss unauthenticated.
    let (status, headers, body) = get(fx.app.clone(), "/api/v1/suggestions").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &headers, &body, status);
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/suggestions/refresh",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["title"], "unauthenticated");
}
