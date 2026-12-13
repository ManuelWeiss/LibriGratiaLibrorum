//! Negative-shape contract tests.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn negative_shapes_return_problem_json() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;

    // Wrong types / missing required fields / unknown fields are all
    // 400 problem+json, never 500, never HTML.
    let alice_book_uri = format!("/api/v1/books/{}", fx.alice_book_uuid);
    let cases: Vec<(&str, &str, Option<&str>, &str, &str)> = vec![
        (
            "login wrong type",
            "POST",
            None,
            "/api/v1/auth/login",
            r#"{"username": 123, "password": "x"}"#,
        ),
        (
            "login missing field",
            "POST",
            None,
            "/api/v1/auth/login",
            r#"{"username": "alice"}"#,
        ),
        (
            "login malformed",
            "POST",
            None,
            "/api/v1/auth/login",
            "not-json",
        ),
        (
            "shelf wrong type",
            "POST",
            Some(&fx.alice_cookie),
            "/api/v1/shelves",
            r#"{"name": 42}"#,
        ),
        (
            "shelf missing name",
            "POST",
            Some(&fx.alice_cookie),
            "/api/v1/shelves",
            r#"{"shared": false}"#,
        ),
        (
            "shelf unknown field",
            "POST",
            Some(&fx.alice_cookie),
            "/api/v1/shelves",
            r#"{"name": "x", "extra": 1}"#,
        ),
        (
            "patch wrong type",
            "PATCH",
            Some(&fx.alice_cookie),
            &alice_book_uri,
            r#"{"title": 42}"#,
        ),
        (
            "patch empty",
            "PATCH",
            Some(&fx.alice_cookie),
            &alice_book_uri,
            r#"{}"#,
        ),
        (
            "patch unknown field",
            "PATCH",
            Some(&fx.alice_cookie),
            &alice_book_uri,
            r#"{"bogus_field": "X"}"#,
        ),
        (
            "patch wrong-typed relation",
            "PATCH",
            Some(&fx.alice_cookie),
            &alice_book_uri,
            r#"{"authors": "X"}"#,
        ),
        (
            "patch empty relation entry",
            "PATCH",
            Some(&fx.alice_cookie),
            &alice_book_uri,
            r#"{"tags": [""]}"#,
        ),
        (
            "bulk wrong type",
            "POST",
            Some(&fx.alice_cookie),
            "/api/v1/books/bulk-edit",
            r#"{"uuids": "x", "patch": {"language": "de"}}"#,
        ),
        (
            "bulk missing uuids",
            "POST",
            Some(&fx.alice_cookie),
            "/api/v1/books/bulk-edit",
            r#"{"patch": {"language": "de"}}"#,
        ),
        (
            "shelf-add wrong type",
            "POST",
            Some(&fx.alice_cookie),
            "/api/v1/shelves/whatever/books",
            r#"{"book_uuid": 123}"#,
        ),
    ];
    for (label, method, cookie, uri, body) in cases {
        let (s, h, b) = send(fx.app.clone(), method, uri, cookie, None, Some(body)).await;
        assert_eq!(
            s,
            StatusCode::BAD_REQUEST,
            "{label}: must be 400, got {s}: {}",
            String::from_utf8_lossy(&b)
        );
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_input", "{label}");
        assert_ne!(
            content_type(&h).as_deref(),
            Some("text/html; charset=utf-8"),
            "{label}: never HTML"
        );
    }
    // Oversized field (> formats ParseLimits max_field_len 8192,
    // owner-ordered tightening) is 400, not truncation nor 500.
    let huge = "x".repeat(8_193);
    let body = serde_json::json!({"title": huge}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
    // Oversized body (> Axum's 2MB JSON limit) collapses to the same
    // 400 problem+json (not 413/500/HTML; see module docs).
    let big = format!(
        "{{\"username\": \"{}\", \"password\": \"x\"}}",
        "a".repeat(3 * 1024 * 1024)
    );
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/login",
        None,
        None,
        Some(&big),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "oversized body must be 400, got {s}"
    );
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
    // Bad pagination strings are 400 problem+json, never 500.
    let (s, h, b) = get_with_cookie(
        fx.app,
        "/api/v1/books?limit=not-a-number",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn unknown_api_routes_return_problem_json() {
    let (_dir, app) = temp_app();
    let spec = served_spec(app.clone()).await;
    for (method, uri) in [
        ("GET", "/api/nope"),
        ("POST", "/api/v1/nope"),
        ("DELETE", "/api/v1/does-not-exist"),
        ("GET", "/api/v1/books-extra"),
        ("POST", "/opds/nope"),
    ] {
        let (s, h, b) = send(app.clone(), method, uri, None, None, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{method} {uri}");
        assert_eq!(
            content_type(&h).as_deref(),
            Some("application/problem+json"),
            "{method} {uri} must keep JSON Content-Type (never HTML)"
        );
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "not_found");
        assert!(!String::from_utf8_lossy(&b).contains("<html"));
    }
}

// ================= mutation canary =================
//
// This test intentionally proves the schema assertions bite: it plants
// a consumer-visible breakage (rename of a required DTO field as the
// API would send it) and asserts validation RED under the canary and
// GREEN without it. The canary mutates only the in-memory JSON the
// validator sees (the server behaviour itself is unchanged and
// covered by the other contract tests); the STATUS.md transcript
// shows the real red→revert cycle against the live server code.
