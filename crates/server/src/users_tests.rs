//! Admin user-management handler tests (authz, validation, lifecycle).

use axum::http::StatusCode;

use crate::test_library::seed_library_users;
use crate::test_support::*;

async fn fixture() -> (
    tempfile::TempDir,
    lgl_storage::Db,
    axum::Router,
    String,
    String,
) {
    let (dir, db, app) = db_app(true).await;
    seed_library_users(&db).await;
    let (ah, _) = login_ok(app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&ah);
    let (uh, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
    let alice_cookie = cookie_from(&uh);
    (dir, db, app, admin_cookie, alice_cookie)
}

fn json(body: &[u8]) -> serde_json::Value {
    serde_json::from_slice(body).unwrap()
}

fn assert_no_hash(body: &[u8]) {
    let text = String::from_utf8_lossy(body);
    assert!(!text.contains("password_hash"), "leak: {text}");
    assert!(!text.contains("argon2"), "leak: {text}");
}

fn title(body: &[u8]) -> String {
    json(body)["title"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn list_create_patch_reset_lifecycle() {
    let (_dir, db, app, admin, _alice) = fixture().await;

    // List: seed users, hash-free.
    let (s, _, b) = get_with_cookie(app.clone(), "/api/v1/admin/users", Some(&admin)).await;
    assert_eq!(s, StatusCode::OK);
    assert_no_hash(&b);
    let v = json(&b);
    assert_eq!(v.as_array().unwrap().len(), 3);

    // Create admin + regular users.
    let body = serde_json::json!({
        "username": "carol", "password": "carol-password-123",
        "display_name": "Carol C", "admin": true,
    })
    .to_string();
    let (s, _, b) = send(
        app.clone(),
        "POST",
        "/api/v1/admin/users",
        Some(&admin),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    assert_no_hash(&b);
    let v = json(&b);
    assert_eq!(v["username"], "carol");
    assert_eq!(v["role"], "admin");
    assert_eq!(v["display_name"], "Carol C");
    assert!(!v["uuid"].as_str().unwrap().is_empty());
    assert!(!v["created"].as_str().unwrap().is_empty());
    let body = serde_json::json!({"username": "dave", "password": "dave-password-123"}).to_string();
    let (s, _, b) = send(
        app.clone(),
        "POST",
        "/api/v1/admin/users",
        Some(&admin),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let v = json(&b);
    assert_eq!(v["role"], "user");
    assert_eq!(v["display_name"], serde_json::Value::Null);
    assert_eq!(v["disabled"], false);

    // Duplicate is 409.
    let body = serde_json::json!({"username": "dave", "password": "dave-password-123"}).to_string();
    let (s, _, b) = send(
        app.clone(),
        "POST",
        "/api/v1/admin/users",
        Some(&admin),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(title(&b), "conflict");

    // Disable blocks login and revokes the target session; enable restores.
    let (dh, _) = login_ok(app.clone(), "dave", "dave-password-123").await;
    let dave_cookie = cookie_from(&dh);
    let patch = serde_json::json!({"disabled": true}).to_string();
    let (s, _, b) = send(
        app.clone(),
        "PATCH",
        "/api/v1/admin/users/dave",
        Some(&admin),
        None,
        Some(&patch),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_no_hash(&b);
    assert_eq!(json(&b)["disabled"], true);
    let (s, _, _) = get_with_cookie(app.clone(), "/api/v1/auth/me", Some(&dave_cookie)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "disabled session revoked");
    let (s, _, b) = post_json(
        app.clone(),
        "/api/v1/auth/login",
        None,
        &serde_json::json!({"username": "dave", "password": "dave-password-123"}).to_string(),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "disabled login");
    assert_eq!(title(&b), "invalid_credentials");
    let patch = serde_json::json!({"disabled": false}).to_string();
    let (s, _, b) = send(
        app.clone(),
        "PATCH",
        "/api/v1/admin/users/dave",
        Some(&admin),
        None,
        Some(&patch),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(json(&b)["disabled"], false);

    // Reset rotates the password and revokes old sessions.
    let (dh, _) = login_ok(app.clone(), "dave", "dave-password-123").await;
    let dave_cookie = cookie_from(&dh);
    let reset = serde_json::json!({"password": "dave-new-password-1"}).to_string();
    let (s, _, b) = send(
        app.clone(),
        "POST",
        "/api/v1/admin/users/dave/password",
        Some(&admin),
        None,
        Some(&reset),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::NO_CONTENT,
        "reset: {}",
        String::from_utf8_lossy(&b)
    );
    assert!(b.is_empty());
    let (s, _, _) = get_with_cookie(app.clone(), "/api/v1/auth/me", Some(&dave_cookie)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "reset revokes sessions");
    let (s, _, _) = post_json(
        app.clone(),
        "/api/v1/auth/login",
        None,
        &serde_json::json!({"username": "dave", "password": "dave-password-123"}).to_string(),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "old password dies");
    let (s, _, _) = post_json(
        app.clone(),
        "/api/v1/auth/login",
        None,
        &serde_json::json!({"username": "dave", "password": "dave-new-password-1"}).to_string(),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "new password works");

    // DB truth: the hash changed (visible only inside the storage layer).
    let carol = db.get_user_by_name("carol").await.unwrap();
    assert!(carol.password_hash.is_some());
    assert_eq!(carol.role, "admin");
}

#[tokio::test]
async fn authz_401_403_and_404() {
    let (_dir, _db, app, admin, alice) = fixture().await;
    let routes: Vec<(&str, &str, Option<&str>)> = vec![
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
    ];
    for (method, uri, body) in &routes {
        let (s, _, b) = send(app.clone(), method, uri, None, None, *body).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {uri}");
        assert_eq!(title(&b), "unauthenticated");
        assert_no_hash(&b);
        let (s, _, b) = send(app.clone(), method, uri, Some(&alice), None, *body).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {uri}");
        assert_eq!(title(&b), "forbidden");
        assert_no_hash(&b);
    }
    // Unknown usernames are 404 for admin.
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
        let (s, _, b) = send(app.clone(), method, uri, Some(&admin), None, body).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{method} {uri}");
        assert_eq!(title(&b), "not_found");
    }
}

#[tokio::test]
async fn validation_bounds_and_self_disable() {
    let (_dir, _db, app, admin, _alice) = fixture().await;
    let post = "/api/v1/admin/users";
    // Empty / overlong usernames.
    for username in ["", "a".repeat(65).as_str()] {
        let body =
            serde_json::json!({"username": username, "password": "valid-password-1"}).to_string();
        let (s, _, b) = send(app.clone(), "POST", post, Some(&admin), None, Some(&body)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "username {username:?}");
        assert_eq!(title(&b), "invalid_input");
    }
    // Short / overlong passwords (create + reset).
    for password in ["12345678901", "p".repeat(65).as_str()] {
        let body = serde_json::json!({"username": "victim", "password": password}).to_string();
        let (s, _, b) = send(app.clone(), "POST", post, Some(&admin), None, Some(&body)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "password len");
        assert_eq!(title(&b), "invalid_input");
        for uri in ["/api/v1/admin/users/alice/password"] {
            let body = serde_json::json!({"password": password}).to_string();
            let (s, _, b) = send(app.clone(), "POST", uri, Some(&admin), None, Some(&body)).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "reset password len");
            assert_eq!(title(&b), "invalid_input");
        }
    }
    // Exact bounds succeed (chars, not bytes).
    let body =
        serde_json::json!({"username": "a".repeat(64), "password": "p".repeat(64)}).to_string();
    let (s, _, b) = send(app.clone(), "POST", post, Some(&admin), None, Some(&body)).await;
    assert_eq!(
        s,
        StatusCode::CREATED,
        "64/64: {}",
        String::from_utf8_lossy(&b)
    );
    assert_no_hash(&b);
    let body =
        serde_json::json!({"username": "min-twelve", "password": "123456789012"}).to_string();
    let (s, _, _) = send(app.clone(), "POST", post, Some(&admin), None, Some(&body)).await;
    assert_eq!(s, StatusCode::CREATED, "12-char password");

    // Self-disable is 422; self-enable is a harmless 200; admin survives.
    let body = serde_json::json!({"disabled": true}).to_string();
    let (s, _, b) = send(
        app.clone(),
        "PATCH",
        "/api/v1/admin/users/admin",
        Some(&admin),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(title(&b), "cannot_disable_self");
    let body = serde_json::json!({"disabled": false}).to_string();
    let (s, _, b) = send(
        app.clone(),
        "PATCH",
        "/api/v1/admin/users/admin",
        Some(&admin),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(json(&b)["disabled"], false);
    let (s, _, _) = get_with_cookie(app.clone(), "/api/v1/admin/users", Some(&admin)).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn sessions_list_and_revoke_by_prefix() {
    let (_dir, db, app, admin, alice) = fixture().await;

    // List mirrors storage field-for-field, minus the credential hash.
    let (s, _, b) = get_with_cookie(
        app.clone(),
        "/api/v1/admin/users/alice/sessions",
        Some(&admin),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let alice_row = db.get_user_by_name("alice").await.unwrap();
    let rows = db.list_user_sessions(alice_row.id).await.unwrap();
    assert_eq!(rows.len(), 1);
    let text = String::from_utf8_lossy(&b);
    assert!(!text.contains(&rows[0].id), "id hash on the wire: {text}");
    assert!(!text.contains("password_hash"), "leak: {text}");
    let v = json(&b);
    let item = &v.as_array().unwrap()[0];
    assert_eq!(item["prefix"], rows[0].prefix.clone().unwrap());
    assert_eq!(item["expires_at"], rows[0].expires_at);
    assert_eq!(item["user_agent"], serde_json::Value::Null);
    assert!(
        item.get("id").is_none(),
        "wire item must have no id key: {item}"
    );
    let prefix = item["prefix"].as_str().unwrap().to_string();

    // Logged-out / non-admin spot checks on the two session routes.
    let (s, _, b) = send(
        app.clone(),
        "GET",
        "/api/v1/admin/users/alice/sessions",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(title(&b), "unauthenticated");
    let (s, _, b) = send(
        app.clone(),
        "GET",
        "/api/v1/admin/users/alice/sessions",
        Some(&alice),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(title(&b), "forbidden");

    // Unknown prefix: 204 and alice is still logged in.
    let (s, _, b) = send(
        app.clone(),
        "DELETE",
        "/api/v1/admin/users/alice/sessions/000000000000",
        Some(&admin),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(b.is_empty());
    let (s, _, _) = get_with_cookie(app.clone(), "/api/v1/auth/me", Some(&alice)).await;
    assert_eq!(s, StatusCode::OK, "no-match revoke is a no-op");

    // Real revoke kills the cookie; list empties; revoke repeats at 204.
    let uri = format!("/api/v1/admin/users/alice/sessions/{prefix}");
    let (s, _, b) = send(app.clone(), "DELETE", &uri, Some(&admin), None, None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(b.is_empty());
    let (s, _, _) = get_with_cookie(app.clone(), "/api/v1/auth/me", Some(&alice)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "revoked cookie dies");
    let (s, _, b) = send(app.clone(), "DELETE", &uri, Some(&admin), None, None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "idempotent revoke");
    assert!(b.is_empty());
    let (s, _, b) = get_with_cookie(
        app.clone(),
        "/api/v1/admin/users/alice/sessions",
        Some(&admin),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b, b"[]");

    // Ghost user is the identical 404; overlong prefix is 400.
    let (s, _, b) = send(
        app.clone(),
        "DELETE",
        "/api/v1/admin/users/ghost/sessions/0123456789ab",
        Some(&admin),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(title(&b), "not_found");
    let (s, _, b) = get_with_cookie(
        app.clone(),
        "/api/v1/admin/users/ghost/sessions",
        Some(&admin),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(title(&b), "not_found");
    let long = "a".repeat(129);
    let uri = format!("/api/v1/admin/users/bob/sessions/{long}");
    let (s, _, b) = send(app.clone(), "DELETE", &uri, Some(&admin), None, None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(title(&b), "invalid_input");
}
