//! Search/missing/duplicates contract tests.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn search_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/search?q=Zebra",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/search", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"][0]["title"], "Alice Zebra");
    assert_eq!(v["items"][0]["file_name"], "alice.epub");
    assert_eq!(v["facets"]["authors"][0]["count"], 1);
    // Missing/empty/oversized q are 400 problem+json.
    for uri in [
        "/api/v1/search",
        "/api/v1/search?q=",
        "/api/v1/search?q=%20%20",
        &format!("/api/v1/search?q={}", "x".repeat(501)),
    ] {
        let (s, h, b) = get_with_cookie(fx.app.clone(), uri, Some(&fx.alice_cookie)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_input");
    }
    // Unauthenticated is 401.
    let (s, h, b) = get_with_cookie(fx.app, "/api/v1/search?q=Zebra", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn missing_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Seed one missing file in bob's collection (sole file of its
    // book, so it is invisible to the book list and visible here).
    let bob_coll_id: i64 = sqlx::query_scalar("SELECT id FROM collections WHERE name = 'bob-priv'")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let missing_book = fx
        .db
        .insert_book("Bob Missing", "bob missing", None, None, None, None, None)
        .await
        .unwrap();
    let missing_file = fx
        .db
        .insert_file(
            missing_book.id,
            bob_coll_id,
            "gone.epub",
            "gone.epub",
            "epub",
            10,
            1,
            "fp-gone",
            None,
        )
        .await
        .unwrap();
    fx.db.mark_missing(&[missing_file.id]).await.unwrap();

    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/books/missing",
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/books/missing", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"][0]["title"], "Bob Missing");
    // Alice sees none; unauthenticated is 401.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/books/missing",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/books/missing", s, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 0);
    let (s, h, b) = get_with_cookie(fx.app, "/api/v1/books/missing", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn duplicates_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Two bob books sharing a content hash; invisible to alice.
    let bob_coll_id: i64 = sqlx::query_scalar("SELECT id FROM collections WHERE name = 'bob-priv'")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    for title in ["Bob Dup One", "Bob Dup Two"] {
        let book = fx
            .db
            .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
            .await
            .unwrap();
        let raw = format!("{}.epub", book.uuid);
        fx.db
            .insert_file(
                book.id,
                bob_coll_id,
                &raw,
                &raw,
                "epub",
                10,
                1,
                &format!("fp-{title}"),
                Some("hash-bob-dup"),
            )
            .await
            .unwrap();
    }
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/duplicates", Some(&fx.bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/duplicates", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 1);
    // Alice sees no group; unauthenticated is 401.
    let (s, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/duplicates", Some(&fx.alice_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/duplicates", s, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 0);
    let (s, h, b) = get_with_cookie(fx.app, "/api/v1/duplicates", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}
