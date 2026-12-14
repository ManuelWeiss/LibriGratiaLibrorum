//! Self-service OPDS-token tests (app suite).

use axum::http::StatusCode;

use crate::test_extra::{collection_uuid_via_api, get_with_basic, seed_token};
use crate::test_files::file_fixture;
use crate::test_support::*;

async fn issue(
    app: axum::Router,
    cookie: &str,
    body: &str,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    post_json(app, "/api/v1/auth/tokens", Some(cookie), body).await
}

#[tokio::test]
async fn token_issue_list_use_revoke_roundtrip() {
    let fx = file_fixture().await;
    let bob_coll = collection_uuid_via_api(fx.app.clone(), &fx.bob_cookie).await;

    // Issue: 201, secret shown once, read-only scope.
    let (s, h, b) = issue(
        fx.app.clone(),
        &fx.bob_cookie,
        r#"{"name":"bob-opds","expires_days":30}"#,
    )
    .await;
    assert_eq!(
        s,
        StatusCode::CREATED,
        "issue: {}",
        String::from_utf8_lossy(&b)
    );
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/json")
    );
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    let token = v["token"].as_str().unwrap().to_string();
    let id = v["id"].as_i64().unwrap();
    assert!(token.starts_with("lgl_"), "token shape: {token}");
    assert_eq!(v["scopes"], serde_json::json!(["read"]));
    assert_eq!(v["name"], "bob-opds");
    assert!(v["expires_at"].as_str().is_some(), "expiry set: {v}");

    // The token works everywhere OPDS needs it — and the feed does
    // not echo it back.
    let (s, _, body) = get_with_auth(fx.app.clone(), "/opds", None, Some(&token)).await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(text.contains("bob-priv"), "bob nav: {text}");
    assert!(
        !text.contains(&token),
        "feed must not echo the token: {text}"
    );
    let (s, _, _) = get_with_auth(
        fx.app.clone(),
        &format!("/opds/collections/{bob_coll}"),
        None,
        Some(&token),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, body) = get_with_auth(
        fx.app.clone(),
        &format!(
            "/api/v1/books/{}/files/{}/download",
            fx.bob_book_uuid, fx.bob_file_id
        ),
        None,
        Some(&token),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, crate::test_build::epub_bytes());
    let (s, _, body) = get_with_auth(
        fx.app.clone(),
        &format!("/api/v1/books/{}/cover", fx.bob_book_uuid),
        None,
        Some(&token),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, crate::test_build::png_bytes());

    // List: no secret material anywhere in the body.
    let (s, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/auth/tokens", Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        !text.contains(&token),
        "list must not repeat the secret: {text}"
    );
    assert!(
        !text.contains("token_hash"),
        "list must not carry hashes: {text}"
    );
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(v[0]["id"], id);
    assert!(
        v[0].get("token").is_none(),
        "no secret key on list items: {v}"
    );

    // Revoke: 204, then the token is the identical 401 everywhere.
    let (s, _, _) = send(
        fx.app.clone(),
        "DELETE",
        &format!("/api/v1/auth/tokens/{id}"),
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _, b) = get_with_auth(fx.app.clone(), "/opds", None, Some(&token)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let ref_v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(ref_v["title"], "unauthenticated");
    let (s, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/auth/tokens", Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(v.as_array().unwrap().is_empty(), "revoked token gone: {v}");
}

#[tokio::test]
async fn token_regenerate_rotates_atomically() {
    let fx = file_fixture().await;
    let (s, _, b) = issue(
        fx.app.clone(),
        &fx.bob_cookie,
        r#"{"name":"rot","expires_days":30}"#,
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    let old_token = v["token"].as_str().unwrap().to_string();
    let old_id = v["id"].as_i64().unwrap();
    let old_expires = v["expires_at"].clone();

    // Regenerate: 201 with a NEW secret, same name + expiry, read scope.
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/auth/tokens/{old_id}/regenerate"),
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(
        s,
        StatusCode::CREATED,
        "regenerate: {}",
        String::from_utf8_lossy(&b)
    );
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    let new_token = v["token"].as_str().unwrap().to_string();
    assert_ne!(new_token, old_token);
    assert_eq!(v["name"], "rot");
    assert_eq!(v["expires_at"], old_expires, "expiry carries over");
    assert_eq!(v["scopes"], serde_json::json!(["read"]));
    let new_id = v["id"].as_i64().unwrap();
    assert_ne!(new_id, old_id);

    // Old token is dead on next use; new token works. List holds
    // exactly one row (the rotated one) and no secret material.
    let (s, _, _) = get_with_auth(fx.app.clone(), "/opds", None, Some(&old_token)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _, _) = get_with_auth(fx.app.clone(), "/opds", None, Some(&new_token)).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/auth/tokens", Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(v[0]["id"], new_id);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        !text.contains(&old_token) && !text.contains(&new_token),
        "{text}"
    );
}

#[tokio::test]
async fn token_cross_user_is_identical_404() {
    let fx = file_fixture().await;
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    let (_row, alice_token) = seed_token(&fx.db, alice.id, r#"["read"]"#, None).await;
    let (s, _, b) = issue(fx.app.clone(), &fx.alice_cookie, r#"{"name":"alice-tok"}"#).await;
    assert_eq!(s, StatusCode::CREATED);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    let alice_tok_id = v["id"].as_i64().unwrap();

    // Bob (with a valid session) revoking/regenerating Alice's id:
    // identical 404 to a nonexistent id, and her token still works.
    let (s1, _, b1) = send(
        fx.app.clone(),
        "DELETE",
        &format!("/api/v1/auth/tokens/{alice_tok_id}"),
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    let (s2, _, b2) = send(
        fx.app.clone(),
        "DELETE",
        "/api/v1/auth/tokens/999999",
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s1, StatusCode::NOT_FOUND);
    assert_eq!(s2, StatusCode::NOT_FOUND);
    assert_eq!(
        b1, b2,
        "cross-user and nonexistent ids must be identical doors"
    );
    let (s1, _, b1) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/auth/tokens/{alice_tok_id}/regenerate"),
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    let (s2, _, b2) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/auth/tokens/999999/regenerate",
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s1, StatusCode::NOT_FOUND);
    assert_eq!(s2, StatusCode::NOT_FOUND);
    assert_eq!(b1, b2);
    // Non-numeric id: same 404 (never a 400 shape oracle).
    let (s, _, b) = send(
        fx.app.clone(),
        "DELETE",
        "/api/v1/auth/tokens/not-a-number",
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(b, b2);
    // Alice's token is untouched.
    let (s, _, _) = get_with_auth(fx.app.clone(), "/opds", None, Some(&alice_token)).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn token_management_is_session_only() {
    let fx = file_fixture().await;
    let bob = fx.db.get_user_by_name("bob").await.unwrap();
    let (_row, read_token) = seed_token(&fx.db, bob.id, r#"["read"]"#, None).await;
    let (_wrow, write_token) = seed_token(&fx.db, bob.id, r#"["read","write"]"#, None).await;

    // Reference 401: no credential at all.
    let (s0, _, ref_body) = get_with_cookie(fx.app.clone(), "/api/v1/auth/tokens", None).await;
    assert_eq!(s0, StatusCode::UNAUTHORIZED);
    assert_eq!(
        get_with_cookie(fx.app.clone(), "/api/v1/auth/tokens", None)
            .await
            .2,
        ref_body
    );

    // A bearer token — even read+write — cannot list, mint, revoke,
    // or rotate. All four are the identical 401.
    for (label, tok) in [("read", &read_token), ("read+write", &write_token)] {
        let (s, _, b) = get_with_auth(fx.app.clone(), "/api/v1/auth/tokens", None, Some(tok)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{label} list");
        assert_eq!(b, ref_body, "{label} list body");
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/auth/tokens",
            None,
            Some(tok),
            Some(r#"{"name":"x"}"#),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{label} issue");
        assert_eq!(b, ref_body, "{label} issue body");
        let (s, _, b) = send(
            fx.app.clone(),
            "DELETE",
            "/api/v1/auth/tokens/1",
            None,
            Some(tok),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{label} revoke");
        assert_eq!(b, ref_body, "{label} revoke body");
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/auth/tokens/1/regenerate",
            None,
            Some(tok),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{label} regenerate");
        assert_eq!(b, ref_body, "{label} regenerate body");
    }
    // Basic on token management is the same 401 (not an OPDS route).
    let (s, _, b) = get_with_basic(
        fx.app.clone(),
        "/api/v1/auth/tokens",
        "bob",
        "bob-password-123",
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(b, ref_body, "Basic on token management must match the 401");
    // Header check: management 401s are problem+json.
    let (s, h, _) = get_with_cookie(fx.app.clone(), "/api/v1/auth/tokens", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
}

#[tokio::test]
async fn token_issue_validation() {
    let fx = file_fixture().await;
    // Auth beats validation: unauthenticated + bad body is 401.
    let (s, _, _) = post_json(fx.app.clone(), "/api/v1/auth/tokens", None, "not json").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // Bad names (empty, whitespace-only, control character).
    for body in [
        r#"{"name":""}"#,
        r#"{"name":"   "}"#,
        "{\"name\":\"bad\nname\"}",
    ] {
        let (s, _, b) = issue(fx.app.clone(), &fx.bob_cookie, body).await;
        assert_eq!(
            s,
            StatusCode::BAD_REQUEST,
            "{body}: {}",
            String::from_utf8_lossy(&b)
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&b).unwrap()["title"],
            "invalid_input"
        );
    }
    // A padded name trims and is valid (stored trimmed).
    let (s, _, b) = issue(fx.app.clone(), &fx.bob_cookie, r#"{"name":" x "}"#).await;
    assert_eq!(
        s,
        StatusCode::CREATED,
        "trimmed name is valid: {}",
        String::from_utf8_lossy(&b)
    );
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["name"], "x");
    // Over-long name (65 chars).
    let long = format!(r#"{{"name":"{}"}}"#, "a".repeat(65));
    let (s, _, _) = issue(fx.app.clone(), &fx.bob_cookie, &long).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Bad expiry values.
    for body in [
        r#"{"name":"ok","expires_days":0}"#,
        r#"{"name":"ok","expires_days":366}"#,
        r#"{"name":"ok","expires_days":-1}"#,
        r#"{"name":"ok","expires_days":"30"}"#,
    ] {
        let (s, _, b) = issue(fx.app.clone(), &fx.bob_cookie, body).await;
        assert_eq!(
            s,
            StatusCode::BAD_REQUEST,
            "{body}: {}",
            String::from_utf8_lossy(&b)
        );
    }
    // Asking for write scope is a 400 (unknown field), never a
    // silently-narrowed token.
    let (s, _, b) = issue(
        fx.app.clone(),
        &fx.bob_cookie,
        r#"{"name":"ok","scopes":["write"]}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
    // Wrong JSON types / malformed body.
    let (s, _, _) = post_json(
        fx.app.clone(),
        "/api/v1/auth/tokens",
        Some(&fx.bob_cookie),
        "{nope",
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _, _) = issue(fx.app.clone(), &fx.bob_cookie, r#"{"name":42}"#).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Missing-required + boundary-valid case.
    let (s, _, _) = issue(fx.app.clone(), &fx.bob_cookie, r#"{"expires_days":5}"#).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _, b) = issue(
        fx.app.clone(),
        &fx.bob_cookie,
        r#"{"name":"edge","expires_days":365}"#,
    )
    .await;
    assert_eq!(
        s,
        StatusCode::CREATED,
        "365 is valid: {}",
        String::from_utf8_lossy(&b)
    );
}
