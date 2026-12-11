//! Login / logout / me / session tests.

use axum::http::{StatusCode, header};

use crate::test_support::*;

#[tokio::test]
async fn login_ok_cookie_flags_and_me_roundtrip() {
    let (_dir, db, app) = db_app(true).await;
    seed_user(&db, "alice", "correct-horse-123", "user").await;
    let (headers, body) = login_ok(app.clone(), "alice", "correct-horse-123").await;
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["username"], "alice");
    assert_eq!(v["role"], "user");
    assert!(v.get("display_name").is_some());
    let set_cookie = headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap();
    assert!(
        set_cookie.starts_with("lgl_session="),
        "cookie name: {set_cookie}"
    );
    assert!(set_cookie.contains("HttpOnly"), "HttpOnly: {set_cookie}");
    assert!(
        set_cookie.contains("SameSite=Lax"),
        "SameSite: {set_cookie}"
    );
    assert!(set_cookie.contains("Path=/"), "Path: {set_cookie}");
    assert!(
        set_cookie.contains("Secure"),
        "Secure (https enforced): {set_cookie}"
    );
    assert!(
        set_cookie.contains("Max-Age=2592000"),
        "Max-Age: {set_cookie}"
    );
    assert!(
        set_cookie.contains("; "),
        "cookie has separators: {set_cookie}"
    );
    assert_security_headers(&headers);
    let cookie = cookie_from(&headers);
    let (status, _, me_body) = get_with_cookie(app, "/api/v1/auth/me", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let me: serde_json::Value = serde_json::from_slice(&me_body).unwrap();
    assert_eq!(me["username"], "alice");
}

#[tokio::test]
async fn login_cookie_secure_only_when_https_enforced() {
    let (_dir, db, app) = db_app(false).await;
    seed_user(&db, "alice", "correct-horse-123", "user").await;
    let (headers, _) = login_ok(app, "alice", "correct-horse-123").await;
    let set_cookie = headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap();
    assert!(
        !set_cookie.contains("Secure"),
        "no Secure over HTTP: {set_cookie}"
    );
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));
}

#[tokio::test]
async fn login_failures_identical_for_wrong_password_and_unknown_user() {
    let (_dir, db, app) = db_app(true).await;
    seed_user(&db, "alice", "correct-horse-123", "user").await;
    let wrong = serde_json::json!({"username": "alice", "password": "wrong-horse-123"}).to_string();
    let (s1, h1, b1) = post_json(app.clone(), "/api/v1/auth/login", None, &wrong).await;
    let ghost =
        serde_json::json!({"username": "ghost", "password": "correct-horse-123"}).to_string();
    let (s2, h2, b2) = post_json(app, "/api/v1/auth/login", None, &ghost).await;
    assert_eq!(s1, StatusCode::UNAUTHORIZED);
    assert_eq!(s2, StatusCode::UNAUTHORIZED);
    assert_eq!(b1, b2, "bodies must be byte-identical (no enumeration)");
    let v1: serde_json::Value = serde_json::from_slice(&b1).unwrap();
    let v2: serde_json::Value = serde_json::from_slice(&b2).unwrap();
    assert_eq!(v1, v2);
    assert_eq!(v1["title"], "invalid_credentials");
    assert_eq!(v1["status"], 401);
    assert_eq!(
        h1.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
    assert_eq!(
        h2.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
    assert!(h1.get(header::SET_COOKIE).is_none());
    assert!(h2.get(header::SET_COOKIE).is_none());
}

#[tokio::test]
async fn login_rate_limit_trips_after_n_failures() {
    let (_dir, db, app) = db_app(true).await;
    seed_user(&db, "alice", "correct-horse-123", "user").await;
    let wrong = serde_json::json!({"username": "alice", "password": "wrong-horse-123"}).to_string();
    for i in 0..5 {
        let (s, _, _) = post_json(app.clone(), "/api/v1/auth/login", None, &wrong).await;
        assert_eq!(
            s,
            StatusCode::UNAUTHORIZED,
            "failure {i} is 401 before the limit"
        );
    }
    let (s, h, b) = post_json(app, "/api/v1/auth/login", None, &wrong).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "6th failure is 429");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "rate_limited");
    assert_eq!(v["status"], 429);
    assert!(h.get(header::RETRY_AFTER).is_some(), "Retry-After present");
    assert!(h.get(header::SET_COOKIE).is_none());
}

#[tokio::test]
async fn logout_kills_session() {
    let (_dir, db, app) = db_app(true).await;
    seed_user(&db, "alice", "correct-horse-123", "user").await;
    let (headers, _) = login_ok(app.clone(), "alice", "correct-horse-123").await;
    let cookie = cookie_from(&headers);
    let (s, _, _) = get_with_cookie(app.clone(), "/api/v1/auth/me", Some(&cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let (s, headers, _) = post_json(app.clone(), "/api/v1/auth/logout", Some(&cookie), "").await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let cleared = headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap();
    assert!(cleared.contains("Max-Age=0"), "cleared cookie: {cleared}");
    let (s, _, b) = get_with_cookie(app.clone(), "/api/v1/auth/me", Some(&cookie)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "unauthenticated");
    let (s, _, _) = get_with_cookie(app.clone(), "/api/v1/collections", Some(&cookie)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // Second logout with the dead cookie is also 401 (logout is protected).
    let (s, _, _) = post_json(app, "/api/v1/auth/logout", Some(&cookie), "").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn me_401_without_cookie_and_invalid_cookie() {
    let (_dir, db, app) = db_app(true).await;
    seed_user(&db, "alice", "correct-horse-123", "user").await;
    for uri in ["/api/v1/auth/me", "/api/v1/collections", "/api/v1/books"] {
        let (s, h, b) = get_with_cookie(app.clone(), uri, None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{uri} without cookie");
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["status"], 401);
        assert_eq!(v["title"], "unauthenticated");
        assert_eq!(
            h.get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/problem+json")
        );
        let (s2, _, _) =
            get_with_cookie(app.clone(), uri, Some("lgl_session=deadbeefdeadbeef")).await;
        assert_eq!(s2, StatusCode::UNAUTHORIZED, "{uri} with bad cookie");
    }
    // Logout without a cookie is 401 as well.
    let (s, _, _) = post_json(app, "/api/v1/auth/logout", None, "").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn expired_session_is_401() {
    let (_dir, db, app) = db_app(true).await;
    let user = seed_user(&db, "alice", "correct-horse-123", "user").await;
    let secret = lgl_auth::mint_session_secret();
    db.create_session(
        &lgl_auth::hash_session_secret(&secret),
        &lgl_auth::session_prefix(&secret),
        user.id,
        "2000-01-01",
        "2099-01-01",
        None,
    )
    .await
    .unwrap();
    let cookie = format!("lgl_session={secret}");
    let (s, _, _) = get_with_cookie(app, "/api/v1/auth/me", Some(&cookie)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn login_rotates_session() {
    let (_dir, db, app) = db_app(true).await;
    seed_user(&db, "alice", "correct-horse-123", "user").await;
    let (h1, _) = login_ok(app.clone(), "alice", "correct-horse-123").await;
    let c1 = cookie_from(&h1);
    let body =
        serde_json::json!({"username": "alice", "password": "correct-horse-123"}).to_string();
    let (s, h2, _) = post_json(app.clone(), "/api/v1/auth/login", Some(&c1), &body).await;
    assert_eq!(s, StatusCode::OK);
    let c2 = cookie_from(&h2);
    assert_ne!(c1, c2, "login rotates the session secret");
    let (s, _, _) = get_with_cookie(app.clone(), "/api/v1/auth/me", Some(&c1)).await;
    assert_eq!(
        s,
        StatusCode::UNAUTHORIZED,
        "old session destroyed on rotation"
    );
    let (s, _, _) = get_with_cookie(app, "/api/v1/auth/me", Some(&c2)).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn login_invalid_json_is_problem_json() {
    let (_dir, db, app) = db_app(true).await;
    seed_user(&db, "alice", "correct-horse-123", "user").await;
    let (s, h, b) = post_json(app, "/api/v1/auth/login", None, "not-json").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["status"], 400);
}
