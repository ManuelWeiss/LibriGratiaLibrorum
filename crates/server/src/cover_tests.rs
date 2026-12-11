//! Cover tests.

use axum::http::StatusCode;

use crate::test_build::png_bytes;
use crate::test_files::file_fixture;
use crate::test_support::*;

#[tokio::test]
async fn cover_requires_readable_source_file() {
    let fx = file_fixture().await;
    // Bob's own cover: served.
    let (s, h, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}/cover", fx.bob_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, png_bytes());
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    assert_security_headers(&h);
    // Shared book: cover sourced only from alice's file. Bob sees
    // the book via his own file but must not get the cover (404
    // identical to detail), alice gets it.
    let (_, _, detail_404) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    let (s, _, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}/cover", fx.both_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(
        b, detail_404,
        "cover denial must be identical to detail 404"
    );
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}/cover", fx.both_book_uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, png_bytes());
    // Admin may read any cover source.
    let (ah, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&ah);
    let (s, _, _) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}/cover", fx.both_book_uuid),
        Some(&admin_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    // Invisible book and coverless book: same 404.
    for uuid in [&fx.alice_book_uuid, &fx.lying_book_uuid] {
        let (s, _, b) = get_with_cookie(
            fx.app.clone(),
            &format!("/api/v1/books/{uuid}/cover"),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{uuid}");
        assert_eq!(b, detail_404);
    }
}

#[tokio::test]
async fn cover_missing_cache_file_is_503() {
    let fx = file_fixture().await;
    let (s, h, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}/cover", fx.nocache_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "file_unavailable");
}
