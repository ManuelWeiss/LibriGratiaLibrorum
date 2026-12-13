//! Hostile-value round on API DTOs + guards (fuzz-api-2).
//!
//! Every test pins a hostile *value* (not just a hostile shape, which
//! the contract negative tests already cover) reaching a handler and
//! asserts the server-side enforcement location answers with the
//! uniform `problem+json` shape: 400 `invalid_input` for invalid
//! values, 404 `not_found` / 422 `not_editable`-style for malformed
//! identifiers (never a format-validation oracle), and clamped
//! pagination. Valid-input behaviour is pinned by the existing
//! contract suites and is not changed here.

use axum::http::StatusCode;

use crate::test_matrix::matrix_fixture;
use crate::test_support::*;

fn title(v: &[u8]) -> String {
    serde_json::from_slice::<serde_json::Value>(v).unwrap()["title"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

async fn patch_raw(
    fx: &crate::test_matrix::MatrixFixture,
    book: &str,
    cookie: &str,
    body: &str,
) -> (StatusCode, Vec<u8>) {
    let (s, _h, b) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{book}"),
        Some(cookie),
        None,
        Some(body),
    )
    .await;
    (s, b)
}

#[tokio::test]
async fn patch_rejects_control_and_whitespace_only_text() {
    let fx = matrix_fixture().await;
    // Whitespace-only / control-only / control-embedded values for
    // every text field must be 400 (title/authors already were; the
    // nullable scalars were not).
    let bodies = [
        r#"{"title": "\u0001\u0002"}"#,
        r#"{"title": "A\u0001B"}"#,
        r#"{"series": "   "}"#,
        r#"{"series": "\u0001"}"#,
        r#"{"publisher": "   "}"#,
        r#"{"pubdate": "\u0001"}"#,
        r#"{"language": "   "}"#,
        r#"{"language": "e\u0001n"}"#,
        r#"{"description": "   "}"#,
        r#"{"description": "\u0001"}"#,
        r#"{"authors": ["\u0001"]}"#,
        r#"{"authors": ["A\u0001B"]}"#,
        r#"{"tags": ["\u0001"]}"#,
        r#"{"tags": ["A\u0001B"]}"#,
        r#"{"identifiers": {"\u0001": "x"}}"#,
        r#"{"identifiers": {"isbn": "\u0001"}}"#,
        r#"{"identifiers": {"isbn": "A\u0001B"}}"#,
        r#"{"title": "line\nbreak"}"#,
        r#"{"series": "a\tb"}"#,
    ];
    for body in bodies {
        // \u0001 in the raw JSON decodes to a real control char in
        // serde, so the 400 must come from `validate_patch`, not
        // from malformed-JSON rejection.
        let (s, b) = patch_raw(&fx, &fx.alice_zebra_uuid, &fx.alice_cookie, body).await;
        assert_eq!(
            s,
            StatusCode::BAD_REQUEST,
            "body {body:?} must be 400, got {s}: {}",
            String::from_utf8_lossy(&b)
        );
        assert_eq!(title(&b), "invalid_input");
    }
    // Untouched after the hostile attempts.
    let (s, _h, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_zebra_uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "Alice Zebra");
}

#[tokio::test]
async fn patch_rejects_hostile_numbers_and_wrong_types() {
    let fx = matrix_fixture().await;
    let bodies = [
        r#"{"series_index": 1e999}"#.to_string(),
        r#"{"series_index": "1"}"#.to_string(),
        r#"{"series_index": [1]}"#.to_string(),
        r#"{"source_rating": -1}"#.to_string(),
        r#"{"source_rating": 11}"#.to_string(),
        r#"{"source_rating": 9999999999}"#.to_string(),
        r#"{"source_rating": 1.5}"#.to_string(),
        r#"{"authors": [1]}"#.to_string(),
        r#"{"authors": [null]}"#.to_string(),
        r#"{"identifiers": []}"#.to_string(),
        r#"{"identifiers": {"isbn": 42}}"#.to_string(),
        r#"{"title": ["x"]}"#.to_string(),
        r#"{"title": {"x": 1}}"#.to_string(),
        // Duplicate JSON keys: serde struct derive rejects these.
        r#"{"title": "a", "title": "b"}"#.to_string(),
        r#"{"language": "de", "language": "fr"}"#.to_string(),
    ];
    for body in bodies {
        let (s, b) = patch_raw(&fx, &fx.alice_zebra_uuid, &fx.alice_cookie, &body).await;
        assert_eq!(
            s,
            StatusCode::BAD_REQUEST,
            "body {body} must be 400, got {s}: {}",
            String::from_utf8_lossy(&b)
        );
        assert_eq!(title(&b), "invalid_input");
    }
    // Deeply nested JSON: serde_json's recursion limit (128) turns
    // this into a JsonRejection, i.e. the same 400, never a crash.
    let deep = format!("{{\"title\": {}}}", "[".repeat(200) + &"]".repeat(200));
    let (s, b) = patch_raw(&fx, &fx.alice_zebra_uuid, &fx.alice_cookie, &deep).await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "deep nesting must be 400, got {s}"
    );
    assert_eq!(title(&b), "invalid_input");
    // Oversized scalars / relation lists (bounds live in
    // `edit_validate::validate_patch`, not the client guard).
    // 8192+1 pins the owner-ordered tightening (was 65537).
    let big = serde_json::json!({"series": "x".repeat(8_193)}).to_string();
    let (s, _) = patch_raw(&fx, &fx.alice_zebra_uuid, &fx.alice_cookie, &big).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let many = serde_json::json!({"authors": vec!["a"; 101]}).to_string();
    let (s, _) = patch_raw(&fx, &fx.alice_zebra_uuid, &fx.alice_cookie, &many).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let many_ids: std::collections::BTreeMap<String, String> = (0..101)
        .map(|i| (format!("k{i}"), "v".to_string()))
        .collect();
    let many_ids = serde_json::json!({"identifiers": many_ids}).to_string();
    let (s, _) = patch_raw(&fx, &fx.alice_zebra_uuid, &fx.alice_cookie, &many_ids).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn pagination_clamps_hostile_numbers() {
    let fx = matrix_fixture().await;
    for (uri, expect_limit, expect_offset) in [
        ("/api/v1/books?limit=-5&offset=-5", 1, 0),
        ("/api/v1/books?limit=0&offset=0", 1, 0),
        ("/api/v1/books?limit=999999&offset=0", 200, 0),
        (
            "/api/v1/books?limit=9223372036854775807&offset=9223372036854775807",
            200,
            i64::MAX,
        ),
        ("/api/v1/search?q=zebra&limit=-1&offset=-1", 1, 0),
        ("/api/v1/books/missing?limit=9999", 200, 0),
        ("/api/v1/duplicates?limit=0&offset=-9", 1, 0),
    ] {
        let (s, _h, b) = get_with_cookie(fx.app.clone(), uri, Some(&fx.alice_cookie)).await;
        assert_eq!(s, StatusCode::OK, "{uri}: {b:?}");
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["limit"], expect_limit, "{uri}");
        assert_eq!(v["offset"], expect_offset, "{uri}");
        assert!(v["total"].as_i64().unwrap() >= 0, "{uri}");
    }
    // Unparseable / overflowing / fractional / duplicate pagination
    // parameters are 400 problem+json (query extractor rejection).
    for uri in [
        "/api/v1/books?limit=abc",
        "/api/v1/books?limit=999999999999999999999999999",
        "/api/v1/books?limit=1.5",
        "/api/v1/books?limit=1&limit=2",
        "/api/v1/books?offset=",
        "/api/v1/search?q=zebra&limit=abc",
    ] {
        let (s, _h, b) = get_with_cookie(fx.app.clone(), uri, Some(&fx.alice_cookie)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}: got {s}");
        assert_eq!(title(&b), "invalid_input", "{uri}");
    }
}

#[tokio::test]
async fn search_rejects_hostile_query_values() {
    let fx = matrix_fixture().await;
    for (label, uri) in [
        ("control-only q", "/api/v1/search?q=%01"),
        ("embedded control q", "/api/v1/search?q=a%01b"),
        ("nul q", "/api/v1/search?q=a%00b"),
        ("whitespace q", "/api/v1/search?q=%20%20"),
        (
            "oversized q",
            &format!("/api/v1/search?q={}", "a".repeat(501)),
        ),
        ("duplicate q", "/api/v1/search?q=zebra&q=other"),
    ] {
        let (s, _h, b) = get_with_cookie(fx.app.clone(), uri, Some(&fx.alice_cookie)).await;
        assert_eq!(
            s,
            StatusCode::BAD_REQUEST,
            "{label} ({uri}): got {s}: {}",
            String::from_utf8_lossy(&b)
        );
        assert_eq!(title(&b), "invalid_input", "{label}");
    }
    // A valid query still works.
    let (s, _h, b) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/search?q=zebra",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b:?}");
}

#[tokio::test]
async fn login_rejects_hostile_shapes() {
    let fx = matrix_fixture().await;
    // Unknown fields are rejected like every other DTO (400), and a
    // username that can never exist (>64 chars, the CLI creation cap)
    // is the identical 401 as unknown-user, never a distinct shape
    // error and never an expensive argon2/limiter-key blowup.
    for (label, body, expect) in [
        (
            "unknown field",
            r#"{"username": "alice", "password": "x", "extra": 1}"#.to_string(),
            StatusCode::BAD_REQUEST,
        ),
        (
            "duplicate key",
            r#"{"username": "alice", "username": "bob", "password": "x"}"#.to_string(),
            StatusCode::BAD_REQUEST,
        ),
        (
            "oversized username",
            serde_json::json!({"username": "a".repeat(65), "password": "x"}).to_string(),
            StatusCode::UNAUTHORIZED,
        ),
        (
            "control username",
            serde_json::json!({"username": "a\u{1}b", "password": "x"}).to_string(),
            StatusCode::UNAUTHORIZED,
        ),
        (
            "empty username",
            r#"{"username": "", "password": "x"}"#.to_string(),
            StatusCode::UNAUTHORIZED,
        ),
        (
            "wrong-typed password",
            r#"{"username": "alice", "password": 42}"#.to_string(),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (s, _h, b) = post_json(fx.app.clone(), "/api/v1/auth/login", None, &body).await;
        assert_eq!(
            s,
            expect,
            "{label}: got {s}: {}",
            String::from_utf8_lossy(&b)
        );
        if expect == StatusCode::BAD_REQUEST {
            assert_eq!(title(&b), "invalid_input", "{label}");
        } else {
            assert_eq!(title(&b), "invalid_credentials", "{label}");
        }
    }
    // Deeply nested login body is the same 400, not a crash.
    let deep = format!("{{\"username\": {}}}", "[".repeat(200) + &"]".repeat(200));
    let (s, _h, _b) = post_json(fx.app.clone(), "/api/v1/auth/login", None, &deep).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn shelf_rejects_hostile_names_and_uuids() {
    let fx = matrix_fixture().await;
    for (label, body) in [
        ("whitespace name", r#"{"name": "   "}"#.to_string()),
        (
            "control name",
            serde_json::json!({"name": "a\u{1}b"}).to_string(),
        ),
        (
            "201-char name",
            serde_json::json!({"name": "a".repeat(201)}).to_string(),
        ),
        (
            "wrong-typed shared",
            r#"{"name": "ok", "shared": "yes"}"#.to_string(),
        ),
        ("duplicate key", r#"{"name": "a", "name": "b"}"#.to_string()),
    ] {
        let (s, _h, b) = post_json(
            fx.app.clone(),
            "/api/v1/shelves",
            Some(&fx.alice_cookie),
            &body,
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{label}: got {s}");
        assert_eq!(title(&b), "invalid_input", "{label}");
    }
    // Malformed uuids are the identical 404 / generic 422, never
    // 400 (no format oracle) and never 500.
    let (s, _h, b) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/books/not-a-uuid",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(title(&b), "not_found");
    let (s, _h, _b) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/shelves/not-a-uuid",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Shelf add: malformed book uuid is the identical 404.
    let (s, _h, _b) = post_json(
        fx.app.clone(),
        "/api/v1/shelves/whatever/books",
        Some(&fx.alice_cookie),
        r#"{"book_uuid": "not-a-uuid"}"#,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn batch_endpoints_reject_hostile_uuid_and_id_lists() {
    let fx = matrix_fixture().await;
    // Duplicate keys and wrong-typed lists are 400 on every batch DTO.
    for (uri, body) in [
        (
            "/api/v1/books/bulk-edit",
            r#"{"uuids": ["x"], "uuids": ["y"], "patch": {"language": "de"}}"#,
        ),
        ("/api/v1/books/merge", r#"{"book_uuids": ["x", "x"]}"#), // 1 distinct -> 400 (<2)
        ("/api/v1/books/merge", r#"{"book_uuids": "x"}"#),
        ("/api/v1/shelves/s/books/batch", r#"{"book_uuids": [42]}"#),
        (
            "/api/v1/shelves/s/books/batch",
            r#"{"book_uuids": ["ok"], "book_uuids": ["ok"]}"#,
        ),
    ] {
        let (s, _h, b) = post_json(fx.app.clone(), uri, Some(&fx.alice_cookie), body).await;
        assert_eq!(
            s,
            StatusCode::BAD_REQUEST,
            "{uri} {body}: got {s}: {}",
            String::from_utf8_lossy(&b)
        );
        assert_eq!(title(&b), "invalid_input", "{uri} {body}");
    }
    // Malformed uuids in batches are the generic 422 (no oracle).
    for (uri, body) in [
        (
            "/api/v1/books/bulk-edit",
            r#"{"uuids": ["not-a-uuid"], "patch": {"language": "de"}}"#,
        ),
        (
            "/api/v1/books/merge",
            r#"{"book_uuids": ["not-a-uuid", "also-bad"]}"#,
        ),
        (
            "/api/v1/shelves/s/books/batch",
            r#"{"book_uuids": ["not-a-uuid"]}"#,
        ),
    ] {
        let (s, _h, b) = post_json(fx.app.clone(), uri, Some(&fx.alice_cookie), body).await;
        // Shelf batch resolves the shelf first: unknown shelf is 404.
        if uri.contains("shelves") {
            assert_eq!(s, StatusCode::NOT_FOUND, "{uri}: got {s}");
        } else {
            assert_eq!(
                s,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{uri}: got {s}: {}",
                String::from_utf8_lossy(&b)
            );
        }
    }
    // Split: negative / huge / fractional file ids.
    for body in [
        r#"{"file_ids": [-1]}"#,
        r#"{"file_ids": [9223372036854775807]}"#,
        r#"{"file_ids": [1.5]}"#,
        r#"{"file_ids": ["1"]}"#,
    ] {
        let uri = format!("/api/v1/books/{}/split", fx.alice_zebra_uuid);
        let (s, _h, b) = post_json(fx.app.clone(), &uri, Some(&fx.alice_cookie), body).await;
        if body.contains("1.5") || body.contains("\"1\"") {
            assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: got {s}");
        } else {
            assert_eq!(
                s,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{body}: got {s}: {}",
                String::from_utf8_lossy(&b)
            );
        }
    }
    // Merge `into` hostile values.
    for body in [
        r#"{"book_uuids": ["a", "b"], "into": "  "}"#,
        r#"{"book_uuids": ["a", "b"], "into": "c"}"#,
        r#"{"book_uuids": ["a", "b"], "into": 42}"#,
    ] {
        let (s, _h, _b) = post_json(
            fx.app.clone(),
            "/api/v1/books/merge",
            Some(&fx.alice_cookie),
            body,
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: got {s}");
    }
    // Deep nesting on a batch endpoint is the same 400.
    let deep = format!("{{\"file_ids\": {}}}", "[".repeat(200) + &"]".repeat(200));
    let uri = format!("/api/v1/books/{}/split", fx.alice_zebra_uuid);
    let (s, _h, _b) = post_json(fx.app.clone(), &uri, Some(&fx.alice_cookie), &deep).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn oversized_bodies_collapse_to_400_on_every_json_endpoint() {
    let fx = matrix_fixture().await;
    // Each body is > Axum's 2MB Json cap but < the values' own caps
    // for some fields; all must be the uniform 400, never 413/500.
    let big_title = serde_json::json!({"title": "x".repeat(2_500_000)}).to_string();
    let split_uri = format!("/api/v1/books/{}/split", fx.alice_zebra_uuid);
    let cases: Vec<(String, String)> = vec![
        (format!("/api/v1/books/{}", fx.alice_zebra_uuid), big_title),
        (
            "/api/v1/shelves".to_string(),
            serde_json::json!({"name": "x".repeat(2_500_000)}).to_string(),
        ),
        (
            "/api/v1/books/bulk-edit".to_string(),
            serde_json::json!({"uuids": ["x".repeat(2_500_000)], "patch": {"language": "de"}})
                .to_string(),
        ),
        (
            split_uri,
            serde_json::json!({"file_ids": vec![1i64; 1_500_000]}).to_string(),
        ),
    ];
    for (uri, body) in &cases {
        let (s, _h, b) = post_json(fx.app.clone(), uri, Some(&fx.alice_cookie), body).await;
        // PATCH is not POST; use send for it.
        let (s, b) = if uri.contains("/books/") && !uri.contains("split") && !uri.contains("bulk") {
            let (s, _h, b) = send(
                fx.app.clone(),
                "PATCH",
                uri,
                Some(&fx.alice_cookie),
                None,
                Some(body),
            )
            .await;
            (s, b)
        } else {
            (s, b)
        };
        assert_eq!(
            s,
            StatusCode::BAD_REQUEST,
            "{uri}: oversized body must be 400, got {s}: {}",
            String::from_utf8_lossy(&b)
                .chars()
                .take(200)
                .collect::<String>()
        );
        assert_eq!(title(&b), "invalid_input", "{uri}");
    }
}
