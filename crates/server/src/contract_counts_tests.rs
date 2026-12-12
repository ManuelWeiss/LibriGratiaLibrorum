//! Post-filter counts/facets contract test.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn counts_and_facets_are_post_filter() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;

    // /books totals are per-user; neither equals the global count (2).
    for (cookie, title) in [
        (&fx.alice_cookie, "Alice Zebra"),
        (&fx.bob_cookie, "Bob Zebra"),
    ] {
        let (s, _, body) = get_with_cookie(fx.app.clone(), "/api/v1/books", Some(cookie)).await;
        assert_eq!(s, StatusCode::OK);
        assert_valid_response_body(&spec, "get", "/api/v1/books", s, &body);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["total"], 1, "post-filter total: {v}");
        assert_eq!(v["items"][0]["title"], title);
    }
    // Collection book_count is post-filter (alice 1, never 2).
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/collections",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/collections", s, &body);
    let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(cols.as_array().unwrap()[0]["book_count"], 1);
    // Search totals + facet counts are post-filter and shift only for
    // the authorized user when a visible book is added.
    for (cookie, title) in [
        (&fx.alice_cookie, "Alice Zebra"),
        (&fx.bob_cookie, "Bob Zebra"),
    ] {
        let v = crate::test_extra::search_json(fx.app.clone(), "Zebra", Some(cookie)).await;
        assert_valid_response_body(
            &spec,
            "get",
            "/api/v1/search",
            StatusCode::OK,
            &serde_json::to_vec(&v).unwrap(),
        );
        crate::test_extra::assert_single_hit(&v, title);
        assert_eq!(
            v["facets"]["authors"][0]["count"], 1,
            "facet counts are post-filter: {v}"
        );
        assert_eq!(v["facets"]["formats"][0]["count"], 1);
    }
    let alice_coll_id: i64 =
        sqlx::query_scalar("SELECT id FROM collections WHERE name = 'alice-priv'")
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    crate::test_extra::add_zebra_nights(&fx.db, alice_coll_id).await;
    let v = crate::test_extra::search_json(fx.app.clone(), "Zebra", Some(&fx.alice_cookie)).await;
    assert_eq!(v["total"], 2);
    assert_eq!(v["facets"]["authors"][0]["count"], 2);
    let v = crate::test_extra::search_json(fx.app.clone(), "Zebra", Some(&fx.bob_cookie)).await;
    assert_eq!(
        v["total"], 1,
        "bob is unaffected by alice's visible book: {v}"
    );
    // Shelf book_count re-checks visibility: hide the book and the
    // count drops to zero (the membership row still exists).
    let shelf_uuid = crate::test_extra::make_shelf(
        fx.app.clone(),
        &fx.alice_cookie,
        "Watch",
        &fx.alice_book_uuid,
    )
    .await;
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/shelves/{uuid}", s, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["book_count"], 1);
    fx.db.set_book_hidden(fx.alice_book_id, true).await.unwrap();
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        v["book_count"], 0,
        "hidden books recompute out of the shelf count: {v}"
    );
    assert!(v["books"].as_array().unwrap().is_empty());
}
