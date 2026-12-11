//! Download tests.

use axum::http::StatusCode;

use crate::test_build::{epub_bytes, mobi_bytes};
use crate::test_files::file_fixture;
use crate::test_support::*;

#[tokio::test]
async fn download_happy_path_and_sniffed_mime() {
    let fx = file_fixture().await;
    let (s, h, body) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/download",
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
    assert_eq!(
        h.get("content-disposition").and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"bob.epub\"")
    );
    assert_eq!(
        h.get("content-length").and_then(|v| v.to_str().ok()),
        Some(epub_bytes().len().to_string().as_str())
    );
    assert_security_headers(&h);

    // `.epub` name, MOBI content: sniffed MIME wins over extension.
    let (s, h, body) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/download",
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
    assert_eq!(
        h.get("content-disposition").and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"lying.epub\"")
    );

    // `.mobi` name, EPUB content: same, reversed.
    let (s, h, body) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/download",
            fx.epub_lying_book_uuid, fx.epub_lying_file_id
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

    // Bob downloads his own file of the shared book.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/download",
            fx.both_book_uuid, fx.both_bob_file_id
        ),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, epub_bytes());
    // Alice downloads her file of the shared book; admin his too.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/download",
            fx.both_book_uuid, fx.both_alice_file_id
        ),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, epub_bytes());
    let (ah, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&ah);
    let (s, _, _) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/download",
            fx.alice_book_uuid, fx.alice_file_id
        ),
        Some(&admin_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn download_idor_cross_book_and_wrong_collection_are_404_identical() {
    let fx = file_fixture().await;
    // Reference 404: detail of an invisible book.
    let (_, _, detail_404) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    let cases = [
        // Cross-book swap: bob's file id under alice's uuid.
        format!(
            "/api/v1/books/{}/files/{}/download",
            fx.alice_book_uuid, fx.bob_file_id
        ),
        // Right book, file in a collection bob cannot read.
        format!(
            "/api/v1/books/{}/files/{}/download",
            fx.both_book_uuid, fx.both_alice_file_id
        ),
        // Nonexistent file id.
        format!("/api/v1/books/{}/files/999999/download", fx.bob_book_uuid),
        // Non-numeric file id.
        format!("/api/v1/books/{}/files/abc/download", fx.bob_book_uuid),
        // Invisible book, its own file id.
        format!(
            "/api/v1/books/{}/files/{}/download",
            fx.alice_book_uuid, fx.alice_file_id
        ),
    ];
    for uri in &cases {
        let (s, h, b) = get_with_cookie(fx.app.clone(), uri, Some(&fx.bob_cookie)).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(
            b, detail_404,
            "{uri}: must be byte-identical to the detail 404"
        );
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        assert!(h.get("content-disposition").is_none(), "{uri}");
    }
}

#[tokio::test]
async fn download_missing_on_disk_is_503() {
    let fx = file_fixture().await;
    // The book is visible (row says present); the disk file is absent.
    let (s, _, _) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.ghost_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, h, b) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/download",
            fx.ghost_book_uuid, fx.ghost_file_id
        ),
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
    assert_eq!(v["status"], 503);
}
