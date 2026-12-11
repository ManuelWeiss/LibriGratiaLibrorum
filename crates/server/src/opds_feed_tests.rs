//! OPDS feed tests (app suite).

use axum::http::{StatusCode, header};

use crate::test_extra::collection_uuid_via_api;
use crate::test_files::file_fixture;
use crate::test_support::*;

#[tokio::test]
async fn opds_navigation_filtered_per_user() {
    let fx = file_fixture().await;
    // Unauthenticated is 401 `problem+json` with a Basic challenge.
    let (s, h, b) = get_with_cookie(fx.app.clone(), "/opds", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
    let www = h
        .get(header::WWW_AUTHENTICATE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(www.contains("Basic"), "WWW-Authenticate: {www}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "unauthenticated");

    let alice_coll = collection_uuid_via_api(fx.app.clone(), &fx.alice_cookie).await;
    let bob_coll = collection_uuid_via_api(fx.app.clone(), &fx.bob_cookie).await;

    let (s, h, body) = get_with_cookie(fx.app.clone(), "/opds", Some(&fx.alice_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/atom+xml; charset=utf-8")
    );
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(text.contains("alice-priv"), "alice nav: {text}");
    assert!(!text.contains("bob-priv"), "bob must not leak: {text}");
    assert!(text.contains(&format!("/opds/collections/{alice_coll}")));
    assert!(text.contains("/opds/opensearch.xml"), "search link: {text}");
    assert_security_headers(&h);

    let (s, _, body) = get_with_cookie(fx.app.clone(), "/opds", Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(text.contains("bob-priv"), "bob nav: {text}");
    assert!(!text.contains("alice-priv"), "alice must not leak: {text}");
    assert!(text.contains(&format!("/opds/collections/{bob_coll}")));
    // OpenSearch description: static, authenticated, points at REST search.
    let (s, h, body) =
        get_with_cookie(fx.app.clone(), "/opds/opensearch.xml", Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/opensearchdescription+xml")
    );
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(text.contains("<ShortName>Libri</ShortName>"), "{text}");
    assert!(text.contains("/api/v1/search?q={searchTerms}"), "{text}");
    // Unauthenticated OpenSearch is the same 401 + challenge as the feeds.
    let (s, h, _) = get_with_cookie(fx.app.clone(), "/opds/opensearch.xml", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert!(
        h.get(header::WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("Basic")
    );
}

#[tokio::test]
async fn opds_acquisition_feed_filtered_and_links() {
    let fx = file_fixture().await;
    let alice_coll = collection_uuid_via_api(fx.app.clone(), &fx.alice_cookie).await;
    let bob_coll = collection_uuid_via_api(fx.app.clone(), &fx.bob_cookie).await;

    // Alice's feed: own + shared books only, download + own-source
    // cover links, no bob-only titles and no bob download links.
    let (s, h, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{alice_coll}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/atom+xml; charset=utf-8")
    );
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(text.contains("Alice Only"), "alice feed: {text}");
    assert!(text.contains("Both Worlds"), "alice feed: {text}");
    assert!(!text.contains("Bob Only"), "bob book must not leak: {text}");
    assert!(
        !text.contains("Lying Epub"),
        "bob book must not leak: {text}"
    );
    assert!(
        text.contains(&format!(
            "/api/v1/books/{}/files/{}/download",
            fx.alice_book_uuid, fx.alice_file_id
        )),
        "alice download link: {text}"
    );
    assert!(
        text.contains(&format!("/api/v1/books/{}/cover", fx.both_book_uuid)),
        "cover sourced from alice file must be linked for alice: {text}"
    );
    assert!(
        !text.contains(&format!(
            "/api/v1/books/{}/files/{}/download",
            fx.bob_book_uuid, fx.bob_file_id
        )),
        "bob download link must not appear: {text}"
    );

    // Bob's feed: no alice-only book; both-worlds entry links his
    // own file but not alice's file, and not the alice-sourced cover.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{bob_coll}"),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(text.contains("Bob Only"), "bob feed: {text}");
    assert!(text.contains("Both Worlds"), "bob feed: {text}");
    assert!(
        !text.contains("Alice Only"),
        "alice book must not leak: {text}"
    );
    assert!(
        text.contains(&format!(
            "/api/v1/books/{}/files/{}/download",
            fx.both_book_uuid, fx.both_bob_file_id
        )),
        "bob own-file link: {text}"
    );
    assert!(
        !text.contains(&format!(
            "/api/v1/books/{}/files/{}/download",
            fx.both_book_uuid, fx.both_alice_file_id
        )),
        "alice file of shared book must not be linked to bob: {text}"
    );
    assert!(
        !text.contains(&format!("/api/v1/books/{}/cover", fx.both_book_uuid)),
        "alice-sourced cover must not be linked to bob: {text}"
    );
    assert!(
        text.contains(&format!("/api/v1/books/{}/cover", fx.bob_book_uuid)),
        "bob own cover must be linked: {text}"
    );

    // Invisible collection is the identical 404 as a nonexistent uuid.
    let (s1, _, b1) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{alice_coll}"),
        Some(&fx.bob_cookie),
    )
    .await;
    let (s2, _, b2) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{NONEXISTENT_UUID}"),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s1, StatusCode::NOT_FOUND);
    assert_eq!(s2, StatusCode::NOT_FOUND);
    assert_eq!(
        b1, b2,
        "invisible and nonexistent collection must be identical"
    );

    // Cross-user download through the OPDS link target is the
    // identical 404 as book detail.
    let (_, _, detail_404) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    let (s, _, b) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/download",
            fx.alice_book_uuid, fx.alice_file_id
        ),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(b, detail_404);

    // Hidden books drop out of the feed.
    let bob_book = fx.db.get_book_by_uuid(&fx.bob_book_uuid).await.unwrap();
    fx.db.set_book_hidden(bob_book.id, true).await.unwrap();
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{bob_coll}"),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        !text.contains("Bob Only"),
        "hidden book must drop out: {text}"
    );
}
