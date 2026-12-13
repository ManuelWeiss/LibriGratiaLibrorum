//! Admin user-management contract tests.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;
use crate::test_support::{cookie_from, login_ok};

fn assert_no_hash(text: &[u8], where_: &str) {
    let body = String::from_utf8_lossy(text);
    assert!(
        !body.contains("password_hash"),
        "{where_} must not contain password_hash: {body}"
    );
    assert!(
        !body.contains("argon2"),
        "{where_} must not contain argon2: {body}"
    );
}

#[tokio::test]
async fn admin_users_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (admin_headers, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&admin_headers);

    // Logged-out is the identical 401 on every route.
    for (method, uri, body) in [
        ("GET", "/api/v1/admin/users", None),
        (
            "POST",
            "/api/v1/admin/users",
            Some(r#"{"username":"x1","password":"valid-password-1"}"#),
        ),
        (
            "PATCH",
            "/api/v1/admin/users/bob",
            Some(r#"{"disabled":true}"#),
        ),
        (
            "POST",
            "/api/v1/admin/users/bob/password",
            Some(r#"{"password":"valid-password-1"}"#),
        ),
    ] {
        let (s, h, b) = send(fx.app.clone(), method, uri, None, None, body).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {uri}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "unauthenticated");
        assert_declared_status(&spec, &method.to_lowercase(), uri_declared(method, uri), s);
    }

    // Authenticated non-admin is 403 forbidden on every route.
    for (method, uri, body) in [
        ("GET", "/api/v1/admin/users", None),
        (
            "POST",
            "/api/v1/admin/users",
            Some(r#"{"username":"x1","password":"valid-password-1"}"#),
        ),
        (
            "PATCH",
            "/api/v1/admin/users/bob",
            Some(r#"{"disabled":true}"#),
        ),
        (
            "POST",
            "/api/v1/admin/users/bob/password",
            Some(r#"{"password":"valid-password-1"}"#),
        ),
    ] {
        let (s, h, b) = send(
            fx.app.clone(),
            method,
            uri,
            Some(&fx.alice_cookie),
            None,
            body,
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {uri}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "forbidden", "{method} {uri}");
        assert_declared_status(&spec, &method.to_lowercase(), uri_declared(method, uri), s);
    }

    // List: 200 array, schema-valid, no hash substrings.
    let (status, headers, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/admin/users", Some(&admin_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/admin/users", status, &body);
    assert_no_hash(&body, "GET /api/v1/admin/users");
    assert_security_headers(&headers);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let names: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["username"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["admin", "alice", "bob"]);
    for user in v.as_array().unwrap() {
        assert!(!user["uuid"].as_str().unwrap().is_empty());
        assert!(!user["created"].as_str().unwrap().is_empty());
        assert_eq!(user["disabled"], false);
    }
    assert_eq!(v[0]["role"], "admin");
    assert_eq!(v[1]["role"], "user");

    // Create an admin user: 201, schema-valid.
    let create = serde_json::json!({
        "username": "carol",
        "password": "carol-password-123",
        "display_name": "Carol",
        "admin": true,
    })
    .to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/admin/users",
        Some(&admin_cookie),
        None,
        Some(&create),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_valid_response_body(&spec, "post", "/api/v1/admin/users", status, &resp);
    assert_no_hash(&resp, "POST /api/v1/admin/users (carol)");
    let created: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(created["username"], "carol");
    assert_eq!(created["role"], "admin");
    assert_eq!(created["display_name"], "Carol");
    assert_eq!(created["disabled"], false);

    // Default role is user; omitted display_name is null.
    let create = serde_json::json!({
        "username": "dave",
        "password": "dave-password-123",
    })
    .to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/admin/users",
        Some(&admin_cookie),
        None,
        Some(&create),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_valid_response_body(&spec, "post", "/api/v1/admin/users", status, &resp);
    assert_no_hash(&resp, "POST /api/v1/admin/users (dave)");
    let dave: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(dave["role"], "user");
    assert_eq!(dave["display_name"], serde_json::Value::Null);

    // Disable dave: 200 schema-valid; disabled login is the same 401 as
    // wrong credentials; re-enable restores login.
    let patch = r#"{"disabled":true}"#.to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "PATCH",
        "/api/v1/admin/users/dave",
        Some(&admin_cookie),
        None,
        Some(&patch),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(
        &spec,
        "patch",
        "/api/v1/admin/users/{username}",
        status,
        &resp,
    );
    assert_no_hash(&resp, "PATCH /api/v1/admin/users/dave");
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["disabled"], true);
    let (s, h, b) = login_request(fx.app.clone(), "dave", "dave-password-123").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "disabled login");
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_credentials");
    let enable = r#"{"disabled":false}"#.to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "PATCH",
        "/api/v1/admin/users/dave",
        Some(&admin_cookie),
        None,
        Some(&enable),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(
        &spec,
        "patch",
        "/api/v1/admin/users/{username}",
        status,
        &resp,
    );
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["disabled"], false);
    let (s, _, _) = login_request(fx.app.clone(), "dave", "dave-password-123").await;
    assert_eq!(s, StatusCode::OK, "re-enabled login");

    // Password reset: 204, old password dies, new password works.
    let reset = serde_json::json!({"password": "dave-new-password-123"}).to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/admin/users/dave/password",
        Some(&admin_cookie),
        None,
        Some(&reset),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_declared_status(
        &spec,
        "post",
        "/api/v1/admin/users/{username}/password",
        status,
    );
    assert!(resp.is_empty());
    let (s, _, _) = login_request(fx.app.clone(), "dave", "dave-password-123").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "old password");
    let (s, _, _) = login_request(fx.app.clone(), "dave", "dave-new-password-123").await;
    assert_eq!(s, StatusCode::OK, "new password");

    // Unknown usernames are the identical 404 on both per-user routes.
    for (method, uri, body) in [
        (
            "PATCH",
            "/api/v1/admin/users/ghost",
            Some(r#"{"disabled":true}"#),
        ),
        (
            "POST",
            "/api/v1/admin/users/ghost/password",
            Some(r#"{"password":"valid-password-1"}"#),
        ),
    ] {
        let (s, h, b) = send(fx.app.clone(), method, uri, Some(&admin_cookie), None, body).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{method} {uri}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "not_found");
    }

    // Self-disable is 422 and changes nothing.
    let (s, h, b) = send(
        fx.app.clone(),
        "PATCH",
        "/api/v1/admin/users/admin",
        Some(&admin_cookie),
        None,
        Some(r#"{"disabled":true}"#),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "cannot_disable_self");
    assert_declared_status(&spec, "patch", "/api/v1/admin/users/{username}", s);
    let (status, _, _) =
        get_with_cookie(fx.app.clone(), "/api/v1/admin/users", Some(&admin_cookie)).await;
    assert_eq!(status, StatusCode::OK, "admin still active");

    // Self-reset (as carol): allowed, kills the old session, new login works.
    let (carol_headers, _) = login_ok(fx.app.clone(), "carol", "carol-password-123").await;
    let carol_cookie = cookie_from(&carol_headers);
    let reset = serde_json::json!({"password": "carol-new-password-123"}).to_string();
    let (s, _, _) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/admin/users/carol/password",
        Some(&carol_cookie),
        None,
        Some(&reset),
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "self-reset");
    let (s, _, _) = get_with_cookie(fx.app.clone(), "/api/v1/auth/me", Some(&carol_cookie)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "old session revoked");
    let (s, _, _) = login_request(fx.app.clone(), "carol", "carol-new-password-123").await;
    assert_eq!(s, StatusCode::OK, "new password login");
}

/// Slice-1 hash-leak scan, sharpened for sessions: a session secret
/// and its stored id hash are both 64 lowercase hex chars, while the
/// only hex that may cross the wire is the 12-char `prefix`. Any run
/// of more than 16 lowercase hex chars in a response body is therefore
/// a leaked secret, regardless of field name.
fn assert_no_hex_secret(text: &[u8], where_: &str) {
    let body = String::from_utf8_lossy(text);
    let mut run = 0usize;
    for ch in body.chars() {
        if ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase() {
            run += 1;
            assert!(
                run <= 16,
                "{where_} contains a >16-char hex run (leaked secret?): {body}"
            );
        } else {
            run = 0;
        }
    }
}

fn uri_declared(_method: &str, uri: &str) -> &'static str {
    match uri {
        "/api/v1/admin/users" => "/api/v1/admin/users",
        "/api/v1/admin/users/bob" => "/api/v1/admin/users/{username}",
        "/api/v1/admin/users/bob/password" => "/api/v1/admin/users/{username}/password",
        _ => "/api/v1/admin/users",
    }
}

#[tokio::test]
async fn admin_users_validation_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (admin_headers, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&admin_headers);

    async fn expect_400(
        app: axum::Router,
        spec: &serde_json::Value,
        method: &str,
        uri: &str,
        cookie: Option<&str>,
        body: Option<&str>,
        label: &str,
    ) {
        let (s, h, b) = send(app, method, uri, cookie, None, body).await;
        assert_eq!(
            s,
            StatusCode::BAD_REQUEST,
            "{label}: must be 400, got {s}: {}",
            String::from_utf8_lossy(&b)
        );
        let v = assert_problem(spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_input", "{label}");
    }

    let post = "/api/v1/admin/users";
    // Username bounds: empty and 65 chars.
    for (label, username) in [
        ("empty username", "".to_string()),
        ("65-char username", "a".repeat(65)),
    ] {
        let body =
            serde_json::json!({"username": username, "password": "valid-password-1"}).to_string();
        expect_400(
            fx.app.clone(),
            &spec,
            "POST",
            post,
            Some(&admin_cookie),
            Some(&body),
            label,
        )
        .await;
    }
    // Password bounds: 11 and 65 chars.
    for (label, password) in [
        ("short password", "12345678901".to_string()),
        ("65-char password", "p".repeat(65)),
    ] {
        let body = serde_json::json!({"username": "victim-user", "password": password}).to_string();
        expect_400(
            fx.app.clone(),
            &spec,
            "POST",
            post,
            Some(&admin_cookie),
            Some(&body),
            label,
        )
        .await;
    }
    // Display-name bound: 129 chars is 400 invalid_input.
    let body = serde_json::json!({
        "username": "overlong-name-user",
        "password": "valid-password-1",
        "display_name": "d".repeat(129),
    })
    .to_string();
    expect_400(
        fx.app.clone(),
        &spec,
        "POST",
        post,
        Some(&admin_cookie),
        Some(&body),
        "129-char display_name",
    )
    .await;
    // Boundary successes (chars, not bytes): 64-char username + 64-char
    // password, and a 64-char unicode username + 12-char unicode password.
    let body =
        serde_json::json!({"username": "a".repeat(64), "password": "p".repeat(64)}).to_string();
    let (s, _, resp) = send(
        fx.app.clone(),
        "POST",
        post,
        Some(&admin_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "64/64 boundary must pass");
    assert_valid_response_body(&spec, "post", post, s, &resp);
    assert_no_hash(&resp, "POST boundary");
    let body = serde_json::json!({
        "username": "é".repeat(64),
        "password": "🔐".repeat(12),
    })
    .to_string();
    let (s, _, resp) = send(
        fx.app.clone(),
        "POST",
        post,
        Some(&admin_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "unicode 64/12 char boundary");
    assert_valid_response_body(&spec, "post", post, s, &resp);
    // 128-char display_name boundary (chars, not bytes) passes.
    let body = serde_json::json!({
        "username": "boundary-name-user",
        "password": "valid-password-1",
        "display_name": "é".repeat(128),
    })
    .to_string();
    let (s, _, resp) = send(
        fx.app.clone(),
        "POST",
        post,
        Some(&admin_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::CREATED,
        "128-char unicode display_name boundary"
    );
    assert_valid_response_body(&spec, "post", post, s, &resp);

    // Shape errors are also plain 400 invalid_input.
    expect_400(
        fx.app.clone(),
        &spec,
        "POST",
        post,
        Some(&admin_cookie),
        Some(r#"{"username":"ok-user","password":"valid-password-1","extra":1}"#),
        "unknown field",
    )
    .await;
    expect_400(
        fx.app.clone(),
        &spec,
        "POST",
        post,
        Some(&admin_cookie),
        Some(r#"{"username":"ok-user"}"#),
        "missing password",
    )
    .await;
    expect_400(
        fx.app.clone(),
        &spec,
        "PATCH",
        "/api/v1/admin/users/alice",
        Some(&admin_cookie),
        Some(r#"{"disabled":"yes"}"#),
        "wrong-typed disabled",
    )
    .await;
    expect_400(
        fx.app.clone(),
        &spec,
        "POST",
        "/api/v1/admin/users/alice/password",
        Some(&admin_cookie),
        Some(r#"{"password":"short"}"#),
        "short reset password",
    )
    .await;
    let too_long_reset = serde_json::json!({"password": "p".repeat(65)}).to_string();
    expect_400(
        fx.app.clone(),
        &spec,
        "POST",
        "/api/v1/admin/users/alice/password",
        Some(&admin_cookie),
        Some(&too_long_reset),
        "65-char reset password",
    )
    .await;

    // Duplicate username is 409 (usernames are not secret).
    let body = serde_json::json!({"username": "alice", "password": "valid-password-1"}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        post,
        Some(&admin_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "conflict");
    assert_declared_status(&spec, "post", post, s);

    // Authz comes before validation: non-admin + short password is still
    // 403, logged-out + short password is still 401.
    let short = serde_json::json!({"username": "alice", "password": "short"}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        post,
        Some(&fx.alice_cookie),
        None,
        Some(&short),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "forbidden");
    let (s, h, b) = send(fx.app.clone(), "POST", post, None, None, Some(&short)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
}

#[tokio::test]
async fn admin_user_sessions_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (admin_headers, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&admin_headers);
    const LIST: &str = "/api/v1/admin/users/{username}/sessions";
    const REVOKE: &str = "/api/v1/admin/users/{username}/sessions/{prefix}";

    // Logged-out is the identical 401, non-admin is 403, on both routes.
    for (method, uri, declared) in [
        ("GET", "/api/v1/admin/users/alice/sessions", LIST),
        (
            "DELETE",
            "/api/v1/admin/users/alice/sessions/0123456789ab",
            REVOKE,
        ),
    ] {
        let (s, h, b) = send(fx.app.clone(), method, uri, None, None, None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {uri}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "unauthenticated");
        assert_declared_status(&spec, &method.to_lowercase(), declared, s);
        let (s, h, b) = send(
            fx.app.clone(),
            method,
            uri,
            Some(&fx.alice_cookie),
            None,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {uri}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "forbidden");
        assert_declared_status(&spec, &method.to_lowercase(), declared, s);
    }

    // Ground truth from storage: alice has exactly the session her
    // fixture login created. The wire shape must mirror it field for
    // field — and must not contain its id hash or her cookie secret.
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    let db_rows = fx.db.list_user_sessions(alice.id).await.unwrap();
    assert_eq!(db_rows.len(), 1, "fixture login mints one session");
    let alice_secret = fx
        .alice_cookie
        .split_once('=')
        .map(|(_, v)| v)
        .unwrap_or("");
    assert_eq!(alice_secret.len(), 64, "session secret is 64 hex chars");

    let (status, headers, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/admin/users/alice/sessions",
        Some(&admin_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", LIST, status, &body);
    assert_no_hash(&body, "GET sessions");
    assert_no_hex_secret(&body, "GET sessions");
    assert_security_headers(&headers);
    let text = String::from_utf8_lossy(&body);
    assert!(
        !text.contains(&db_rows[0].id),
        "id hash must not cross the wire: {text}"
    );
    assert!(
        !text.contains(alice_secret),
        "cookie secret must not cross the wire: {text}"
    );
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let items = v.as_array().unwrap();
    assert_eq!(items.len(), 1);
    let item = &items[0];
    let mut keys: Vec<&str> = item
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["absolute_expires_at", "expires_at", "prefix", "user_agent"],
        "exactly the four non-secret fields, no id/secret key"
    );
    assert_eq!(item["prefix"], db_rows[0].prefix.clone().unwrap());
    assert_eq!(item["prefix"].as_str().unwrap().len(), 12);
    assert_eq!(item["expires_at"], db_rows[0].expires_at);
    assert_eq!(
        item["absolute_expires_at"],
        db_rows[0]
            .absolute_expires_at
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null)
    );
    assert_eq!(
        item["user_agent"],
        db_rows[0]
            .user_agent
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null)
    );
    let prefix = item["prefix"].as_str().unwrap().to_string();

    // Unknown username: identical 404 on both routes.
    for (method, uri, declared) in [
        ("GET", "/api/v1/admin/users/ghost/sessions", LIST),
        (
            "DELETE",
            "/api/v1/admin/users/ghost/sessions/0123456789ab",
            REVOKE,
        ),
    ] {
        let (s, h, b) = send(fx.app.clone(), method, uri, Some(&admin_cookie), None, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{method} {uri}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "not_found");
        assert_declared_status(&spec, &method.to_lowercase(), declared, s);
    }

    // Revoking an unknown prefix: 204, empty body, alice's session
    // untouched (idempotence — share-remove precedent).
    let (s, _, b) = send(
        fx.app.clone(),
        "DELETE",
        "/api/v1/admin/users/alice/sessions/000000000000",
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_declared_status(&spec, "delete", REVOKE, s);
    assert!(b.is_empty());
    let (s, _, _) =
        get_with_cookie(fx.app.clone(), "/api/v1/auth/me", Some(&fx.alice_cookie)).await;
    assert_eq!(s, StatusCode::OK, "unknown-prefix revoke must be a no-op");

    // Overlong prefix (129 chars) is 400 invalid_input, not a revoke.
    let long = "a".repeat(129);
    let uri = format!("/api/v1/admin/users/alice/sessions/{long}");
    let (s, h, b) = send(
        fx.app.clone(),
        "DELETE",
        &uri,
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
    assert_declared_status(&spec, "delete", REVOKE, s);

    // Real revoke by prefix: 204, alice's cookie dies (401), the list
    // is empty, and repeating the revoke is still 204.
    let uri = format!("/api/v1/admin/users/alice/sessions/{prefix}");
    let (s, _, b) = send(
        fx.app.clone(),
        "DELETE",
        &uri,
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_declared_status(&spec, "delete", REVOKE, s);
    assert!(b.is_empty());
    let (s, h, b) =
        get_with_cookie(fx.app.clone(), "/api/v1/auth/me", Some(&fx.alice_cookie)).await;
    assert_eq!(
        s,
        StatusCode::UNAUTHORIZED,
        "revoked session cookie must die"
    );
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
    let (s, _, b) = send(
        fx.app.clone(),
        "DELETE",
        &uri,
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "revoke is idempotent");
    assert!(b.is_empty());
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/admin/users/alice/sessions",
        Some(&admin_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", LIST, status, &body);
    assert_no_hex_secret(&body, "GET sessions after revoke");
    assert_eq!(body, b"[]");
}
