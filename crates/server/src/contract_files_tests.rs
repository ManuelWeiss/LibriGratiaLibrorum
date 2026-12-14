//! Download/cover contract tests.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn download_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let uri = format!(
        "/api/v1/books/{}/files/{}/download",
        fx.bob_book_uuid, fx.bob_file_id
    );
    let (status, headers, body) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_declared_status(
        &spec,
        "get",
        "/api/v1/books/{uuid}/files/{file_id}/download",
        status,
    );
    // Binary surface: no JSON schema (content types are tightened;
    // the Vec<u8> placeholder schema remains — see module docs).
    // MIME is sniffed from content, disposition derived.
    assert_eq!(
        content_type(&headers).as_deref(),
        Some("application/epub+zip")
    );
    assert_eq!(
        headers
            .get("content-disposition")
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"bob.epub\"")
    );
    assert_eq!(
        headers.get("content-length").and_then(|v| v.to_str().ok()),
        Some(epub_bytes().len().to_string().as_str())
    );
    assert_eq!(body, epub_bytes());
    assert_security_headers(&headers);
    // Cross-user download is the identical 404 as detail.
    let (_, _, detail_404) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    let (s, h, b) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/download",
            fx.alice_book_uuid, fx.alice_file_id
        ),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(
        b, detail_404,
        "download denial byte-identical to detail 404"
    );
    assert_problem(&spec, &h, &b, s);
    // Unauthenticated is 401.
    let (s, h, b) = get_with_cookie(fx.app, &uri, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn content_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let uri = format!(
        "/api/v1/books/{}/files/{}/content",
        fx.bob_book_uuid, fx.bob_file_id
    );
    let (status, headers, body) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_declared_status(
        &spec,
        "get",
        "/api/v1/books/{uuid}/files/{file_id}/content",
        status,
    );
    assert_eq!(
        content_type(&headers).as_deref(),
        Some("application/epub+zip")
    );
    assert_eq!(
        headers
            .get("content-disposition")
            .and_then(|v| v.to_str().ok()),
        Some("inline")
    );
    assert_eq!(
        headers.get("content-length").and_then(|v| v.to_str().ok()),
        Some(epub_bytes().len().to_string().as_str())
    );
    assert_eq!(
        headers
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some("default-src 'none'; sandbox")
    );
    assert_eq!(
        headers.get("accept-ranges").and_then(|v| v.to_str().ok()),
        Some("bytes")
    );
    assert_eq!(body, epub_bytes());
    // nosniff is global; the sandboxed CSP replaces (not augments)
    // the app default for this endpoint only.
    assert_eq!(
        headers
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    // Invisible/nonexistent is the identical 404; unauth is 401.
    let (_, _, detail_404) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    let (s, h, b) = get_with_cookie(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/content",
            fx.alice_book_uuid, fx.alice_file_id
        ),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(b, detail_404, "content denial byte-identical to detail 404");
    assert_problem(&spec, &h, &b, s);
    let (s, h, b) = get_with_cookie(fx.app, &uri, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn content_range_contract() {
    use crate::test_support::get_with_range;
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let uri = format!(
        "/api/v1/books/{}/files/{}/content",
        fx.bob_book_uuid, fx.bob_file_id
    );
    // 206 single slice: declared, byte-exact, carries Content-Range.
    let total = epub_bytes().len();
    let (s, h, body) =
        get_with_range(fx.app.clone(), &uri, Some(&fx.bob_cookie), "bytes=0-99").await;
    assert_eq!(s, StatusCode::PARTIAL_CONTENT);
    assert_declared_status(
        &spec,
        "get",
        "/api/v1/books/{uuid}/files/{file_id}/content",
        s,
    );
    assert_eq!(body, epub_bytes()[0..100]);
    assert_eq!(
        h.get("content-range").and_then(|v| v.to_str().ok()),
        Some(format!("bytes 0-99/{total}").as_str())
    );
    assert_eq!(
        h.get("accept-ranges").and_then(|v| v.to_str().ok()),
        Some("bytes")
    );
    // 416 multi-range: declared, problem+json, Content-Range */total.
    let (s, h, b) = get_with_range(
        fx.app.clone(),
        &uri,
        Some(&fx.bob_cookie),
        "bytes=0-9,20-30",
    )
    .await;
    assert_eq!(s, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_declared_status(
        &spec,
        "get",
        "/api/v1/books/{uuid}/files/{file_id}/content",
        s,
    );
    assert_eq!(
        h.get("content-range").and_then(|v| v.to_str().ok()),
        Some(format!("bytes */{total}").as_str())
    );
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "range_not_satisfiable");
    // Download still ignores Range (200, no Content-Range).
    let dl = format!(
        "/api/v1/books/{}/files/{}/download",
        fx.bob_book_uuid, fx.bob_file_id
    );
    let (s, h, body) = get_with_range(fx.app.clone(), &dl, Some(&fx.bob_cookie), "bytes=0-9").await;
    assert_eq!(s, StatusCode::OK);
    assert!(h.get("content-range").is_none());
    assert_eq!(body, epub_bytes());
}

#[tokio::test]
async fn cover_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let uri = format!("/api/v1/books/{}/cover", fx.bob_book_uuid);
    let (status, headers, body) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_declared_status(&spec, "get", "/api/v1/books/{uuid}/cover", status);
    assert_eq!(content_type(&headers).as_deref(), Some("image/png"));
    assert_eq!(body, png_bytes());
    assert_security_headers(&headers);
    // Coverless/invisible book: identical 404.
    let (s, h, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}/cover", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_found");
    // Unauthenticated is 401.
    let (s, h, b) = get_with_cookie(fx.app, &uri, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}
