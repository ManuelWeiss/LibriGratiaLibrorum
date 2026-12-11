//! Search / missing / duplicates tests.

use axum::http::StatusCode;

use crate::test_matrix::matrix_fixture;
use crate::test_support::*;

#[tokio::test]
async fn search_totals_and_facets_hide_inaccessible_books() {
    let fx = matrix_fixture().await;
    // Unauthenticated + missing/empty q are 400/401, never 200.
    let (s, _, _) = get_with_cookie(fx.app.clone(), "/api/v1/search?q=Zebra", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    for uri in [
        "/api/v1/search",
        "/api/v1/search?q=",
        "/api/v1/search?q=%20%20",
    ] {
        let (s, h, b) = get_with_cookie(fx.app.clone(), uri, Some(&fx.alice_cookie)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "invalid_input");
        assert_eq!(v["status"], 400);
    }
    // Each user matches exactly their own Zebra book; the shared
    // author facet counts 1 for each (never 3 globally).
    for (cookie, title) in [
        (&fx.alice_cookie, "Alice Zebra"),
        (&fx.bob_cookie, "Bob Zebra"),
    ] {
        let (s, _, body) =
            get_with_cookie(fx.app.clone(), "/api/v1/search?q=Zebra", Some(cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["total"], 1, "post-filter total: {v}");
        assert_eq!(v["items"].as_array().unwrap().len(), 1);
        assert_eq!(v["items"][0]["title"], title);
        assert_eq!(v["facets"]["authors"][0]["name"], "Zed Author");
        assert_eq!(v["facets"]["authors"][0]["count"], 1);
        assert_eq!(v["facets"]["formats"][0]["name"], "epub");
        assert_eq!(v["facets"]["formats"][0]["count"], 1);
    }
    // Hidden books drop out of search entirely.
    fx.db.set_book_hidden(fx.bob_zebra_id, true).await.unwrap();
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/search?q=Zebra",
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 0);
    assert!(v["items"].as_array().unwrap().is_empty());
    assert!(v["facets"]["authors"].as_array().unwrap().is_empty());
    fx.db.set_book_hidden(fx.bob_zebra_id, false).await.unwrap();
    // Add a book in alice's collection: alice's totals + facet
    // counts shift, bob's do not.
    let zed = fx.db.ensure_author("Zed Author").await.unwrap();
    let extra = fx
        .db
        .insert_book("Zebra Nights", "zebra nights", None, None, None, None, None)
        .await
        .unwrap();
    fx.db.link_author(extra.id, zed, 0).await.unwrap();
    let raw = format!("{}.epub", extra.uuid);
    fx.db
        .insert_file(
            extra.id,
            fx.alice_coll_id,
            &raw,
            &raw,
            "epub",
            10,
            1,
            "fp-zn",
            None,
        )
        .await
        .unwrap();
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/search?q=Zebra",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 2, "alice gains the new book: {v}");
    assert_eq!(v["facets"]["authors"][0]["count"], 2);
    // Pagination over the post-filter set.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/search?q=Zebra&limit=1&offset=1",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 2);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/search?q=Zebra",
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 1, "bob is unaffected by alice's book: {v}");
    assert_eq!(v["facets"]["authors"][0]["count"], 1);
}

#[tokio::test]
async fn missing_and_duplicates_are_filtered() {
    let fx = matrix_fixture().await;
    // Missing: each user sees only their own missing file.
    for (cookie, title) in [
        (&fx.alice_cookie, "Alice Missing"),
        (&fx.bob_cookie, "Bob Missing"),
    ] {
        let (s, _, body) =
            get_with_cookie(fx.app.clone(), "/api/v1/books/missing", Some(cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["total"], 1, "missing total: {v}");
        assert_eq!(v["items"][0]["title"], title);
        assert!(
            v["items"][0]["filename"]
                .as_str()
                .unwrap()
                .ends_with(".epub")
        );
    }
    // Duplicates: each user sees only their wholly-owned group; the
    // cross-collection pair is hidden from both; admin sees all 3.
    for cookie in [&fx.alice_cookie, &fx.bob_cookie] {
        let (s, _, body) =
            get_with_cookie(fx.app.clone(), "/api/v1/duplicates", Some(cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["total"], 1, "duplicate groups: {v}");
        assert_eq!(v["groups"].as_array().unwrap().len(), 1);
        assert_eq!(v["groups"][0]["file_count"], 2);
        assert_eq!(v["groups"][0]["book_count"], 2);
    }
    let (s, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/duplicates", Some(&fx.alice_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["groups"][0]["content_hash"], "hash-alice-dup");
    let (s, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/duplicates", Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["groups"][0]["content_hash"], "hash-bob-dup");
    let (ah, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&ah);
    let (s, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/duplicates", Some(&admin_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 3, "admin sees all groups incl. cross: {v}");
    let (s, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/books/missing", Some(&admin_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 2);
    // Unauthenticated is 401 on both.
    for uri in ["/api/v1/books/missing", "/api/v1/duplicates"] {
        let (s, _, _) = get_with_cookie(fx.app.clone(), uri, None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{uri}");
    }
}
