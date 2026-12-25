//! POST /api/v1/collections contract tests (private-collection creation).
use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_spec::*;
use crate::test_library::{alice_bob_cookies, seed_library_users};
use crate::test_support::{cookie_from, db_app_with_roots, login_ok};

#[tokio::test]
async fn collections_create_contract() {
    let (dir, db, _app) = db_app_with_roots(true, vec![]).await;
    let (alice, bob, _admin) = seed_library_users(&db).await;
    let _ = (alice, bob);
    // Build a second router over the same DB with an allowlist: the
    // allowed root is a real directory created on disk.
    let allowed = dir.path().join("allowed");
    std::fs::create_dir_all(&allowed).unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let state = crate::state::AppState::with_db_roots(
        dir.path().to_path_buf(),
        db.clone(),
        true,
        vec![allowed.clone()],
    );
    let app = crate::app::build_router(state);
    use axum::extract::connect_info::MockConnectInfo;
    use std::net::SocketAddr;
    let app = app.layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));

    let spec = served_spec(app.clone()).await;
    let (admin_headers, _) = login_ok(app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&admin_headers);
    let (alice_cookie, bob_cookie) = alice_bob_cookies(app.clone()).await;

    // Logged-out is the identical 401.
    let body = serde_json::json!({
        "name": "x1",
        "path": allowed.to_str().unwrap(),
        "mode": "readonly",
    })
    .to_string();
    let (s, h, b) = send(
        app.clone(),
        "POST",
        "/api/v1/collections",
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
    assert_declared_status(&spec, "post", "/api/v1/collections", s);

    // Admin free-form create (outside the allowlist) is 201.
    let body = serde_json::json!({
        "name": "admin-free",
        "path": outside.to_str().unwrap(),
        "mode": "readonly",
    })
    .to_string();
    let (s, _, resp) = send(
        app.clone(),
        "POST",
        "/api/v1/collections",
        Some(&admin_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&resp));
    assert_valid_response_body(&spec, "post", "/api/v1/collections", s, &resp);
    let created: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(created["name"], "admin-free");
    assert_eq!(created["mode"], "readonly");
    assert_eq!(created["level"], "write");
    assert_eq!(created["book_count"], 0);
    assert_eq!(created["owner"], true, "{created}");
    assert!(
        created.get("root_path").is_none(),
        "root_path never exposed: {created}"
    );

    // Non-admin inside the allowlist is 201.
    let inside = allowed.join("sub");
    std::fs::create_dir_all(&inside).unwrap();
    let body = serde_json::json!({
        "name": "alice-inside",
        "path": inside.to_str().unwrap(),
        "mode": "managed",
    })
    .to_string();
    let (s, _, resp) = send(
        app.clone(),
        "POST",
        "/api/v1/collections",
        Some(&alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&resp));
    assert_valid_response_body(&spec, "post", "/api/v1/collections", s, &resp);
    let created: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(created["name"], "alice-inside");
    assert_eq!(created["mode"], "managed");
    assert_eq!(created["level"], "write");
    assert_eq!(created["owner"], true, "{created}");

    // Non-admin outside the allowlist is 403 forbidden (generic detail).
    let body = serde_json::json!({
        "name": "alice-outside",
        "path": outside.to_str().unwrap(),
        "mode": "readonly",
    })
    .to_string();
    let (s, h, b) = send(
        app.clone(),
        "POST",
        "/api/v1/collections",
        Some(&bob_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "forbidden");
    assert_declared_status(&spec, "post", "/api/v1/collections", s);

    // Duplicate name is 409.
    let body = serde_json::json!({
        "name": "alice-inside",
        "path": allowed.to_str().unwrap(),
        "mode": "readonly",
    })
    .to_string();
    let (s, h, b) = send(
        app.clone(),
        "POST",
        "/api/v1/collections",
        Some(&alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "conflict");
    assert_declared_status(&spec, "post", "/api/v1/collections", s);

    // Bad mode is 400.
    let body = serde_json::json!({
        "name": "bad-mode",
        "path": allowed.to_str().unwrap(),
        "mode": "writable",
    })
    .to_string();
    let (s, h, b) = send(
        app.clone(),
        "POST",
        "/api/v1/collections",
        Some(&alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");

    // Overlong name (201 chars) is 400; unknown field is 400.
    let body = serde_json::json!({
        "name": "a".repeat(201),
        "path": allowed.to_str().unwrap(),
        "mode": "readonly",
    })
    .to_string();
    let (s, h, b) = send(
        app.clone(),
        "POST",
        "/api/v1/collections",
        Some(&alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
    let body = serde_json::json!({
        "name": "ok-name",
        "path": allowed.to_str().unwrap(),
        "mode": "readonly",
        "extra": 1,
    })
    .to_string();
    let (s, h, b) = send(
        app.clone(),
        "POST",
        "/api/v1/collections",
        Some(&alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");

    // Missing directory is 422.
    let missing = allowed.join("does-not-exist");
    let body = serde_json::json!({
        "name": "missing-dir",
        "path": missing.to_str().unwrap(),
        "mode": "readonly",
    })
    .to_string();
    let (s, h, b) = send(
        app.clone(),
        "POST",
        "/api/v1/collections",
        Some(&alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_path");
    assert_declared_status(&spec, "post", "/api/v1/collections", s);

    // Empty allowed_roots: non-admin cannot create at all (403 clear message).
    let (dir2, db2, app2) = db_app_with_roots(true, vec![]).await;
    let _ = dir2;
    let _ = seed_library_users(&db2).await;
    let (alice2, bob2) = alice_bob_cookies(app2.clone()).await;
    let _ = bob2;
    let spec2 = served_spec(app2.clone()).await;
    let body = serde_json::json!({
        "name": "no-roots",
        "path": dir.path().join("allowed").to_str().unwrap(),
        "mode": "readonly",
    })
    .to_string();
    let (s, h, b) = send(
        app2.clone(),
        "POST",
        "/api/v1/collections",
        Some(&alice2),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let v = assert_problem(&spec2, &h, &b, s);
    assert_eq!(v["title"], "forbidden");
    assert!(
        v["detail"].as_str().unwrap().contains("no allowed roots"),
        "empty-config message must say why: {v}"
    );
}

#[tokio::test]
async fn collections_create_s3_contract() {
    let (_dir, db, app) = db_app_with_roots(true, vec![]).await;
    let _ = seed_library_users(&db).await;
    let spec = served_spec(app.clone()).await;
    let (admin_headers, _) = login_ok(app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&admin_headers);
    let (alice_cookie, bob_cookie) = alice_bob_cookies(app.clone()).await;

    // Admin s3 create (no allowed_roots configured at all: the s3
    // branch must not consult it). Wire shape is the existing DTO,
    // with no root/s3 fields leaked.
    let body = serde_json::json!({
        "name": "s3-main",
        "backend": "s3",
        "s3_bucket": "my-bucket",
        "s3_prefix": "books/main",
        "s3_region": "us-east-1",
        "s3_endpoint": "https://s3.example.com",
        "mode": "readonly",
    })
    .to_string();
    let (s, _, resp) = send(
        app.clone(),
        "POST",
        "/api/v1/collections",
        Some(&admin_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&resp));
    assert_valid_response_body(&spec, "post", "/api/v1/collections", s, &resp);
    let created: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(created["name"], "s3-main");
    assert_eq!(created["mode"], "readonly");
    assert_eq!(created["level"], "write");
    assert_eq!(created["owner"], true, "{created}");
    assert!(
        created.get("root_path").is_none(),
        "root_path never exposed: {created}"
    );
    assert!(
        created.get("s3_bucket").is_none(),
        "s3 fields never exposed: {created}"
    );
    // The row is a real s3 registration (NULL root_path in the DB).
    let stored = db.get_collection_by_name("s3-main").await.unwrap();
    assert_eq!(stored.backend, "s3");
    assert_eq!(stored.root_path, None);
    assert_eq!(stored.s3_prefix.as_deref(), Some("books/main"));

    // Non-admin s3 create is 403 forbidden (generic, mirroring the
    // allowlist denial).
    let body = serde_json::json!({
        "name": "alice-s3",
        "backend": "s3",
        "s3_bucket": "my-bucket",
        "s3_prefix": "books/alice",
        "mode": "readonly",
    })
    .to_string();
    let (s, h, b) = send(
        app.clone(),
        "POST",
        "/api/v1/collections",
        Some(&alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "forbidden");
    assert_declared_status(&spec, "post", "/api/v1/collections", s);
    let _ = bob_cookie;

    // Duplicate (bucket, prefix) under a fresh name is 409.
    let body = serde_json::json!({
        "name": "s3-dup",
        "backend": "s3",
        "s3_bucket": "my-bucket",
        "s3_prefix": "books/main",
        "mode": "readonly",
    })
    .to_string();
    let (s, h, b) = send(
        app.clone(),
        "POST",
        "/api/v1/collections",
        Some(&admin_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "conflict");
    assert_declared_status(&spec, "post", "/api/v1/collections", s);

    // Bad backend, bad bucket/prefix, and a non-empty path with s3
    // are all 400 invalid_input.
    for body in [
        serde_json::json!({"name": "bad-be", "backend": "webdav", "s3_bucket": "b", "s3_prefix": "p", "mode": "readonly"}).to_string(),
        serde_json::json!({"name": "bad-bucket", "backend": "s3", "s3_bucket": "", "s3_prefix": "p", "mode": "readonly"}).to_string(),
        serde_json::json!({"name": "bad-prefix", "backend": "s3", "s3_bucket": "b", "s3_prefix": "../p", "mode": "readonly"}).to_string(),
        serde_json::json!({"name": "bad-prefix2", "backend": "s3", "s3_bucket": "b", "s3_prefix": "a//b", "mode": "readonly"}).to_string(),
        serde_json::json!({"name": "bad-path", "backend": "s3", "path": "/tmp", "s3_bucket": "b", "s3_prefix": "p", "mode": "readonly"}).to_string(),
        serde_json::json!({"name": "local-missing-path", "mode": "readonly"}).to_string(),
    ] {
        let (s, h, b) = send(
            app.clone(),
            "POST",
            "/api/v1/collections",
            Some(&admin_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "body {body}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_input", "body {body}");
    }

    // Local creation with the original 3-field payload still works
    // unchanged (needs a real dir; use the fixture's temp dir).
    let local_dir = _dir.path().join("local-s3-check");
    std::fs::create_dir_all(&local_dir).unwrap();
    let body = serde_json::json!({
        "name": "local-still-ok",
        "path": local_dir.to_str().unwrap(),
        "mode": "readonly",
    })
    .to_string();
    let (s, _, resp) = send(
        app.clone(),
        "POST",
        "/api/v1/collections",
        Some(&admin_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&resp));
    let created: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(created["name"], "local-still-ok");
}
