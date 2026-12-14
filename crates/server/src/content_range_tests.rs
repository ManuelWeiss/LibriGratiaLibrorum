//! Inline content `Range` tests (Phase 4 reader slice 2).

use axum::http::StatusCode;

use crate::content::parse_single_range;
use crate::test_build::epub_bytes;
use crate::test_extra::assert_problem_title;
use crate::test_files::file_fixture;
use crate::test_support::*;

#[test]
fn range_parser_units() {
    let total = 2048u64;
    assert_eq!(parse_single_range("bytes=0-99", total), Ok((0, 99)));
    assert_eq!(parse_single_range("bytes=0-", total), Ok((0, 2047)));
    assert_eq!(parse_single_range("bytes=1024-", total), Ok((1024, 2047)));
    assert_eq!(parse_single_range("bytes=-100", total), Ok((1948, 2047)));
    assert_eq!(parse_single_range("bytes=-99999", total), Ok((0, 2047)));
    assert_eq!(parse_single_range("bytes=0-99999", total), Ok((0, 2047)));
    assert_eq!(parse_single_range("bytes=0-0", total), Ok((0, 0)));
    for bad in [
        "bytes=2048-",
        "bytes=2048-2049",
        "bytes=10-5",
        "bytes=-0",
        "bytes=abc",
        "items=0-10",
        "bytes=0-10,20-30",
        "bytes=",
        "bytes=-",
        "bytes=0-1-2",
        "bytes=9999999999999999999999-",
        "bytes=0-9999999999999999999999",
        "",
    ] {
        assert_eq!(parse_single_range(bad, total), Err(()), "{bad}");
    }
    assert_eq!(parse_single_range("bytes=0-", 0), Err(()));
}

#[tokio::test]
async fn content_range_slices_are_byte_exact() {
    let fx = file_fixture().await;
    let uri = format!(
        "/api/v1/books/{}/files/{}/content",
        fx.bob_book_uuid, fx.bob_file_id
    );
    let full = epub_bytes();
    let total = full.len() as u64;
    // Explicit slice.
    let (s, h, body) =
        get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=0-99").await;
    assert_eq!(s, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, full[0..100]);
    assert_eq!(
        h.get("content-range").and_then(|v| v.to_str().ok()),
        Some(format!("bytes 0-99/{total}").as_str())
    );
    assert_eq!(
        h.get("content-length").and_then(|v| v.to_str().ok()),
        Some("100")
    );
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/epub+zip")
    );
    assert_eq!(
        h.get("content-disposition").and_then(|v| v.to_str().ok()),
        Some("inline")
    );
    assert_eq!(
        h.get("accept-ranges").and_then(|v| v.to_str().ok()),
        Some("bytes")
    );
    assert_eq!(
        h.get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some("default-src 'none'; sandbox")
    );
    // Single byte (PK magic).
    let (s, _, body) =
        get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=0-0").await;
    assert_eq!(s, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, vec![b'P']);
    // Open-ended tail.
    let (s, h, body) =
        get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=1948-").await;
    assert_eq!(s, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, full[1948..]);
    assert_eq!(
        h.get("content-range").and_then(|v| v.to_str().ok()),
        Some(format!("bytes 1948-2047/{total}").as_str())
    );
    // Suffix tail (same bytes as open-ended here).
    let (s, _, body) =
        get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=-100").await;
    assert_eq!(s, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, full[1948..]);
    // Oversized suffix and end clamp to the whole file (206, not 416).
    let (s, h, body) =
        get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=-99999").await;
    assert_eq!(s, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, full);
    assert_eq!(
        h.get("content-range").and_then(|v| v.to_str().ok()),
        Some(format!("bytes 0-2047/{total}").as_str())
    );
    let (s, _, body) =
        get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=0-99999").await;
    assert_eq!(s, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, full);
    // No Range is still 200 whole-file.
    let (s, h, body) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert!(h.get("content-range").is_none());
    assert_eq!(body, full);
}

#[tokio::test]
async fn content_range_invalid_is_416_with_problem() {
    let fx = file_fixture().await;
    let uri = format!(
        "/api/v1/books/{}/files/{}/content",
        fx.bob_book_uuid, fx.bob_file_id
    );
    for bad in [
        "bytes=2048-",
        "bytes=10-5",
        "bytes=-0",
        "bytes=abc",
        "items=0-10",
        "bytes=0-10,20-30",
        "bytes=",
    ] {
        let (s, h, b) = get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), bad).await;
        assert_eq!(s, StatusCode::RANGE_NOT_SATISFIABLE, "{bad}");
        assert_eq!(
            h.get("content-range").and_then(|v| v.to_str().ok()),
            Some("bytes */2048"),
            "{bad}"
        );
        assert_eq!(
            h.get("accept-ranges").and_then(|v| v.to_str().ok()),
            Some("bytes"),
            "{bad}"
        );
        assert_problem_title(&h, &b, "range_not_satisfiable");
    }
}

#[tokio::test]
async fn content_range_never_outranks_authz_and_download_ignores_range() {
    let fx = file_fixture().await;
    let ok_uri = format!(
        "/api/v1/books/{}/files/{}/content",
        fx.bob_book_uuid, fx.bob_file_id
    );
    // 401 outranks a good range.
    let (s, _, b) = get_with_range(fx.app.clone(), &ok_uri, None, "bytes=0-9").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "unauthenticated");
    // Invisible 404 (byte-identical to detail) outranks a good range.
    let (_, _, detail_404) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    let denied = format!(
        "/api/v1/books/{}/files/{}/content",
        fx.alice_book_uuid, fx.alice_file_id
    );
    let (s, h, b) =
        get_with_range(fx.app.clone(), &denied, Some(&fx.bob_cookie), "bytes=0-9").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(b, detail_404);
    assert!(h.get("content-range").is_none());
    // Non-numeric / nonexistent file ids are the identical 404 too.
    for uri in [
        format!("/api/v1/books/{}/files/abc/content", fx.bob_book_uuid),
        format!("/api/v1/books/{}/files/999999/content", fx.bob_book_uuid),
    ] {
        let (s, _, b) =
            get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=0-9").await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(b, detail_404, "{uri}");
    }
    // Missing-on-disk stays 503, not 416.
    let ghost = format!(
        "/api/v1/books/{}/files/{}/content",
        fx.ghost_book_uuid, fx.ghost_file_id
    );
    let (s, _, _) = get_with_range(fx.app.clone(), &ghost, Some(&fx.bob_cookie), "bytes=0-9").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    // Download never honours Range: 200 whole-file, no Content-Range.
    let dl = format!(
        "/api/v1/books/{}/files/{}/download",
        fx.bob_book_uuid, fx.bob_file_id
    );
    let (s, h, body) = get_with_range(fx.app.clone(), &dl, Some(&fx.bob_cookie), "bytes=0-9").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, epub_bytes());
    assert!(h.get("content-range").is_none());
    assert_eq!(
        h.get("content-disposition").and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"bob.epub\"")
    );
}
