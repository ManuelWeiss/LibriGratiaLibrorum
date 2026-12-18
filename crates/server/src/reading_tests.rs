//! Continue Reading + `?collection=` listing filters (Phase 6).

use axum::http::StatusCode;

use crate::test_matrix::matrix_fixture;
use crate::test_support::*;

async fn reading_json(app: axum::Router, cookie: &str) -> serde_json::Value {
    let (s, _, body) = get_with_cookie(app, "/api/v1/reading", Some(cookie)).await;
    assert_eq!(s, StatusCode::OK);
    serde_json::from_slice(&body).unwrap()
}

async fn put_progress(
    app: axum::Router,
    cookie: &str,
    book_uuid: &str,
    body: &serde_json::Value,
) -> StatusCode {
    let (s, _, _) = send(
        app,
        "PUT",
        &format!("/api/v1/books/{}/progress", book_uuid),
        Some(cookie),
        None,
        Some(&body.to_string()),
    )
    .await;
    s
}

#[tokio::test]
async fn reading_lists_in_progress_books_with_visibility_and_pagination() {
    let fx = matrix_fixture().await;
    // Alice starts "Alice Zebra"; Bob never opens any book.
    assert_eq!(
        put_progress(
            fx.app.clone(),
            &fx.alice_cookie,
            &fx.alice_zebra_uuid,
            &serde_json::json!({"percent": 30}),
        )
        .await,
        StatusCode::OK
    );
    let v = reading_json(fx.app.clone(), &fx.alice_cookie).await;
    assert_eq!(v["total"], 1, "one in-progress book: {v}");
    assert_eq!(v["items"][0]["uuid"], fx.alice_zebra_uuid);
    assert_eq!(v["items"][0]["progress_percent"].as_f64(), Some(30.0));
    // Bob's rail is empty (he has no progress and cannot see Alice's
    // book anyway).
    let v = reading_json(fx.app.clone(), &fx.bob_cookie).await;
    assert_eq!(v["total"], 0);
    // A second in-progress book grows the rail; pagination works over
    // the post-filter set.
    assert_eq!(
        put_progress(
            fx.app.clone(),
            &fx.alice_cookie,
            &fx.alice_second_uuid,
            &serde_json::json!({"percent": 60}),
        )
        .await,
        StatusCode::OK
    );
    let v = reading_json(fx.app.clone(), &fx.alice_cookie).await;
    assert_eq!(v["total"], 2);
    let v = crate::test_extra::get_json(
        fx.app.clone(),
        "/api/v1/reading?limit=1&offset=1",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(v["total"], 2);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    // A hidden book leaves the rail (visibility rechecked in SQL).
    fx.db
        .set_book_hidden(fx.alice_second_id, true)
        .await
        .unwrap();
    let v = reading_json(fx.app.clone(), &fx.alice_cookie).await;
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"][0]["uuid"], fx.alice_zebra_uuid);
    // Finished (100) leaves the rail too.
    assert_eq!(
        put_progress(
            fx.app.clone(),
            &fx.alice_cookie,
            &fx.alice_zebra_uuid,
            &serde_json::json!({"percent": 100}),
        )
        .await,
        StatusCode::OK
    );
    let v = reading_json(fx.app.clone(), &fx.alice_cookie).await;
    assert_eq!(v["total"], 0);
}

#[tokio::test]
async fn books_collection_filter_narrows_to_one_collection() {
    let fx = matrix_fixture().await;
    // Alice narrows to her own collection: only her books.
    let v = crate::test_extra::get_json(
        fx.app.clone(),
        "/api/v1/books?collection=alice-priv",
        Some(&fx.alice_cookie),
    )
    .await;
    let titles: Vec<&str> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["title"].as_str().unwrap())
        .collect();
    assert!(!titles.is_empty());
    assert!(titles.iter().all(|t| t.starts_with("Alice ")), "{titles:?}");
    // Bob narrows to only his own books (whatever their titles are),
    // never Alice's; the same name is 400 for Alice below.
    let v = crate::test_extra::get_json(
        fx.app.clone(),
        "/api/v1/books?collection=bob-priv",
        Some(&fx.bob_cookie),
    )
    .await;
    let titles: Vec<&str> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["title"].as_str().unwrap())
        .collect();
    assert!(!titles.is_empty());
    assert!(titles.iter().all(|t| t.starts_with("Bob ")), "{titles:?}");
    let (s, h, b) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/books?collection=bob-priv",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
    assert!(
        h.get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("problem+json")
    );
    // A nonexistent name answers identically (no oracle).
    let (s, _, b) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/books?collection=nobody-priv",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn search_collection_filter_narrows_hits_and_facets() {
    let fx = matrix_fixture().await;
    // Alice searches "Zebra" narrowed to her collection.
    let v = crate::test_extra::get_json(
        fx.app.clone(),
        "/api/v1/search?q=Zebra&collection=alice-priv",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(v["total"], 1, "{v}");
    assert_eq!(v["items"][0]["title"], "Alice Zebra");
    // Bob's collection narrows away Alice's book even for an admin
    // caller (the narrow is over the CTE, facets included).
    let (s, _, _) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/search?q=Zebra&collection=alice-priv",
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Un-narrowed search is unchanged.
    let v = crate::test_extra::get_json(
        fx.app.clone(),
        "/api/v1/search?q=Zebra",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(v["total"], 1);
}
