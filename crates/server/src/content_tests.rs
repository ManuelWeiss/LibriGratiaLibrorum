//! Inline content tests (Phase 4 reader slice 1).

use axum::http::StatusCode;

use crate::test_build::{epub_bytes, mobi_bytes};
use crate::test_extra::assert_problem_title;
use crate::test_files::file_fixture;
use crate::test_support::*;

#[tokio::test]
async fn content_happy_path_inline_sniffed_headers() {
    let fx = file_fixture().await;
    let (s, h, body) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/content",
            fx.bob_book_uuid, fx.bob_file_id
        ),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, epub_bytes());
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/epub+zip")
    );
    // Inline with NO filename: no path/name leak.
    assert_eq!(
        h.get("content-disposition").and_then(|v| v.to_str().ok()),
        Some("inline")
    );
    assert_eq!(
        h.get("content-length").and_then(|v| v.to_str().ok()),
        Some(epub_bytes().len().to_string().as_str())
    );
    assert_eq!(
        h.get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        h.get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some("default-src 'none'; sandbox")
    );
    assert_eq!(
        h.get("accept-ranges").and_then(|v| v.to_str().ok()),
        Some("bytes")
    );

    // `.epub` name, MOBI content: sniffed MIME wins over extension.
    let (s, h, body) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/content",
            fx.lying_book_uuid, fx.lying_file_id
        ),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, mobi_bytes());
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/x-mobipocket-ebook")
    );

    // Download is unchanged: still attachment with the filename.
    let (s, h, _) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/download",
            fx.bob_book_uuid, fx.bob_file_id
        ),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        h.get("content-disposition").and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"bob.epub\"")
    );
}

#[tokio::test]
async fn content_idor_invisible_404_identical_and_401() {
    let fx = file_fixture().await;
    let (_, _, detail_404) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    let cases = [
        format!(
            "/api/v1/books/{}/files/{}/content",
            fx.alice_book_uuid, fx.alice_file_id
        ),
        format!(
            "/api/v1/books/{}/files/{}/content",
            fx.both_book_uuid, fx.both_alice_file_id
        ),
        format!("/api/v1/books/{}/files/999999/content", fx.bob_book_uuid),
        format!("/api/v1/books/{}/files/abc/content", fx.bob_book_uuid),
    ];
    for uri in &cases {
        let (s, h, b) = get_with_cookie(fx.app.clone(), uri, Some(&fx.bob_cookie)).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(b, detail_404, "{uri}: byte-identical to detail 404");
        assert!(h.get("content-disposition").is_none(), "{uri}");
    }
    // Unauthenticated is 401.
    let uri = format!(
        "/api/v1/books/{}/files/{}/content",
        fx.bob_book_uuid, fx.bob_file_id
    );
    let (s, h, b) = get_with_cookie(fx.app, &uri, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem_title(&h, &b, "unauthenticated");
}

#[tokio::test]
async fn content_missing_on_disk_is_503() {
    let fx = file_fixture().await;
    let (s, h, b) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/content",
            fx.ghost_book_uuid, fx.ghost_file_id
        ),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert_problem_title(&h, &b, "file_unavailable");
}
