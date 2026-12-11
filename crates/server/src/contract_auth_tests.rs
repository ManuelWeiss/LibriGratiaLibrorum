//! Auth contract tests.

use axum::http::{StatusCode, header};

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn login_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Happy path: 200 CurrentUser (schema-valid) + session cookie.
    let body =
        serde_json::json!({"username": "alice", "password": "alice-password-123"}).to_string();
    let (status, headers, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/login",
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type(&headers).as_deref(), Some("application/json"));
    assert_valid_response_body(&spec, "post", "/api/v1/auth/login", status, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["username"], "alice");
    let set_cookie = headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    for flag in [
        "lgl_session=",
        "HttpOnly",
        "SameSite=Lax",
        "Path=/",
        "Secure",
    ] {
        assert!(
            set_cookie.contains(flag),
            "cookie must carry {flag}: {set_cookie}"
        );
    }
    // Failure: 401 ProblemDetails (wrong password). Byte-identity across
    // failure reasons is asserted in
    // `authz_unauthenticated_identical_across_failure_reasons`.
    let body = serde_json::json!({"username": "alice", "password": "wrong-horse-123"}).to_string();
    let (status, headers, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/login",
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &headers, &resp, status);
    assert_eq!(v["title"], "invalid_credentials");
    assert!(headers.get(header::SET_COOKIE).is_none());
    // Negative shape: malformed JSON is 400 problem+json (see also
    // `negative_shapes_return_problem_json`).
    let (status, headers, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/login",
        None,
        None,
        Some("not-json"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &headers, &resp, status);
    assert_eq!(v["title"], "invalid_input");
    // Rate limit: 429 after the configured failures. Uses a fresh app
    // (fresh limiter) — the wrong-password failure above already
    // counts against this fixture's limiter.
    let (_d, fresh_db, fresh_app) = db_app(true).await;
    seed_user(&fresh_db, "alice", "alice-password-123", "user").await;
    let wrong = serde_json::json!({"username": "alice", "password": "wrong-horse-123"}).to_string();
    for _ in 0..5 {
        let (s, _, _) = send(
            fresh_app.clone(),
            "POST",
            "/api/v1/auth/login",
            None,
            None,
            Some(&wrong),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
    let (s, h, b) = send(
        fresh_app,
        "POST",
        "/api/v1/auth/login",
        None,
        None,
        Some(&wrong),
    )
    .await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "rate_limited");
    assert!(h.get(header::RETRY_AFTER).is_some(), "Retry-After present");
}

#[tokio::test]
async fn logout_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // 204 + cleared cookie, empty body.
    let (status, headers, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/logout",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_declared_status(&spec, "post", "/api/v1/auth/logout", status);
    assert!(body.is_empty(), "204 carries no body");
    let cleared = headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap();
    assert!(cleared.contains("Max-Age=0"), "cleared cookie: {cleared}");
    // The session is gone: /me is now 401.
    let (s, h, b) =
        get_with_cookie(fx.app.clone(), "/api/v1/auth/me", Some(&fx.alice_cookie)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
    // Unauthenticated logout is 401.
    let (s, h, b) = send(fx.app, "POST", "/api/v1/auth/logout", None, None, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
}

#[tokio::test]
async fn me_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, headers, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/auth/me", Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/auth/me", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["username"], "alice");
    assert_eq!(v["role"], "user");
    assert_security_headers(&headers);
    // Bearer happy path (see `download_contract` for the full matrix).
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    let (_, token) = seed_token(&fx.db, alice.id, r#"["read"]"#, None).await;
    let (status, _, body) = send(
        fx.app.clone(),
        "GET",
        "/api/v1/auth/me",
        None,
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/auth/me", status, &body);
    // Unauthenticated is 401, never a redirect.
    let (s, h, b) = get_with_cookie(fx.app, "/api/v1/auth/me", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
    assert!(h.get(header::LOCATION).is_none(), "never redirect");
}
