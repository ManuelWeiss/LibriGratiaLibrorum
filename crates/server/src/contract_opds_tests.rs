//! OPDS contract tests.

use axum::http::{StatusCode, header};

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn opds_navigation_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, headers, body) =
        get_with_cookie(fx.app.clone(), "/opds", Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_declared_status(&spec, "get", "/opds", status);
    // Atom XML surface (spec content key is the served type — see
    // `spec_media_types_are_accurate`).
    assert_eq!(
        content_type(&headers).as_deref(),
        Some("application/atom+xml; charset=utf-8")
    );
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(text.contains("alice-priv"), "alice nav: {text}");
    assert!(!text.contains("bob-priv"), "bob must not leak: {text}");
    assert!(text.contains("/opds/opensearch.xml"), "search link: {text}");
    assert_security_headers(&headers);
    // Unauthenticated is 401 problem+json WITH a Basic challenge.
    let (s, h, b) = get_with_cookie(fx.app, "/opds", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
    let www = h
        .get(header::WWW_AUTHENTICATE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(www.contains("Basic"), "WWW-Authenticate: {www}");
}

#[tokio::test]
async fn opds_acquisition_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, headers, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{}", fx.bob_coll_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_declared_status(&spec, "get", "/opds/collections/{uuid}", status);
    assert_eq!(
        content_type(&headers).as_deref(),
        Some("application/atom+xml; charset=utf-8")
    );
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(text.contains("Bob Zebra"), "bob feed: {text}");
    assert!(text.contains(&format!("/api/v1/books/{}/cover", fx.bob_book_uuid)));
    // Pagination (same bounds as /books; filter-before-paginate): the
    // fixture's bob collection holds one book, so the post-filter
    // total is 1 and slicing is exact. Seed a second visible book to
    // prove slicing is disjoint across pages.
    let bob_coll_id: i64 = sqlx::query_scalar("SELECT id FROM collections WHERE name = 'bob-priv'")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let second = fx
        .db
        .insert_book("Bob Second", "bob second", None, None, None, None, None)
        .await
        .unwrap();
    let raw = format!("{}.epub", second.uuid);
    fx.db
        .insert_file(
            second.id,
            bob_coll_id,
            &raw,
            &raw,
            "epub",
            10,
            1,
            "fp-bob-second",
            None,
        )
        .await
        .unwrap();
    // Default page carries both books + post-filter total 2.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{}", fx.bob_coll_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_declared_status(&spec, "get", "/opds/collections/{uuid}", s);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        text.contains("<opensearch:totalResults>2</opensearch:totalResults>"),
        "{text}"
    );
    assert!(
        text.contains("<opensearch:itemsPerPage>50</opensearch:itemsPerPage>"),
        "{text}"
    );
    assert!(text.contains("Bob Second"), "{text}");
    // First page of two: one entry + next link, no previous.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{}?limit=1&offset=0", fx.bob_coll_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        text.contains("<opensearch:totalResults>2</opensearch:totalResults>"),
        "{text}"
    );
    assert!(text.contains("rel=\"next\""), "{text}");
    assert!(!text.contains("rel=\"previous\""), "{text}");
    // Title-less books fall back to the first readable file's basename
    // (never a path) in `<dc:title>`, else "Untitled".
    let untitled = fx
        .db
        .insert_book("", "", None, None, None, None, None)
        .await
        .unwrap();
    fx.db
        .insert_file(
            untitled.id,
            bob_coll_id,
            "sub/untitled-book.epub",
            "sub/untitled-book.epub",
            "epub",
            10,
            1,
            "fp-bob-untitled",
            None,
        )
        .await
        .unwrap();
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{}", fx.bob_coll_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_declared_status(&spec, "get", "/opds/collections/{uuid}", s);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        text.contains("<dc:title>untitled-book.epub</dc:title>"),
        "{text}"
    );
    assert!(!text.contains("<dc:title></dc:title>"), "{text}");
    assert!(!text.contains("<dc:title>sub/"), "{text}");
    // Bad pagination strings are 400 problem+json (declared).
    let (s, h, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{}?limit=not-a-number", fx.bob_coll_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
    // Unauthenticated is 401.
    let (s, h, b) = get_with_cookie(
        fx.app,
        &format!("/opds/collections/{}", fx.bob_coll_uuid),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn opds_opensearch_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, headers, body) = get_with_cookie(
        fx.app.clone(),
        "/opds/opensearch.xml",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_declared_status(&spec, "get", "/opds/opensearch.xml", status);
    assert_eq!(
        content_type(&headers).as_deref(),
        Some("application/opensearchdescription+xml")
    );
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(text.contains("<OpenSearchDescription"), "{text}");
    assert!(text.contains("/api/v1/search?q={searchTerms}"), "{text}");
    assert_security_headers(&headers);
    // Unauthenticated is 401 problem+json WITH a Basic challenge.
    let (s, h, b) = get_with_cookie(fx.app, "/opds/opensearch.xml", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
    assert!(
        h.get(header::WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("Basic")
    );
}
