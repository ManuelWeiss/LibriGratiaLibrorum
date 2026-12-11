//! Bearer-token auth tests.

use axum::http::{StatusCode, header};
use tower::ServiceExt;

use crate::test_build::{epub_bytes, png_bytes};
use crate::test_extra::seed_token;
use crate::test_files::file_fixture;
use crate::test_support::*;

#[tokio::test]
async fn bearer_token_happy_path_on_all_protected_routes() {
    let fx = file_fixture().await;
    let bob = fx.db.get_user_by_name("bob").await.unwrap();
    let (_row, token) = seed_token(&fx.db, bob.id, r#"["read"]"#, None).await;
    // /me
    let (s, _, body) = get_with_auth(fx.app.clone(), "/api/v1/auth/me", None, Some(&token)).await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["username"], "bob");
    // /books matches the cookie result exactly.
    let (s, _, bearer_books) =
        get_with_auth(fx.app.clone(), "/api/v1/books", None, Some(&token)).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, cookie_books) =
        get_with_cookie(fx.app.clone(), "/api/v1/books", Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(bearer_books, cookie_books);
    // Detail, download, cover all accept the token.
    let (s, _, _) = get_with_auth(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.bob_book_uuid),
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
    assert_eq!(body, epub_bytes());
    let (s, _, body) = get_with_auth(
        fx.app.clone(),
        &format!("/api/v1/books/{}/cover", fx.bob_book_uuid),
        None,
        Some(&token),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, png_bytes());
    // A token still cannot read another user's files.
    let (s, _, _) = get_with_auth(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        None,
        Some(&token),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Logout with a bearer token is a no-op 204; token stays valid.
    let b = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/auth/logout")
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    let res = fx
        .app
        .clone()
        .oneshot(b.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let (s, _, _) = get_with_auth(fx.app.clone(), "/api/v1/auth/me", None, Some(&token)).await;
    assert_eq!(s, StatusCode::OK, "bearer logout must not revoke the token");
}

#[tokio::test]
async fn bearer_failures_are_identical_401() {
    let fx = file_fixture().await;
    let bob = fx.db.get_user_by_name("bob").await.unwrap();
    let (_expired_row, expired) =
        seed_token(&fx.db, bob.id, r#"["read"]"#, Some("2000-01-01 00:00:00")).await;
    let (revoked_row, revoked) = seed_token(&fx.db, bob.id, r#"["read"]"#, None).await;
    fx.db.revoke_token(revoked_row.id).await.unwrap();
    let (_write_row, write_only) = seed_token(&fx.db, bob.id, r#"["write"]"#, None).await;
    let garbage = format!("lgl_{}", "0".repeat(64));

    // Reference: the cookie failure shape.
    let (s0, _, ref_body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/auth/me",
        Some("lgl_session=deadbeef"),
    )
    .await;
    assert_eq!(s0, StatusCode::UNAUTHORIZED);
    let cases: Vec<(&str, Option<String>)> = vec![
        ("garbage token", Some(garbage)),
        ("expired token", Some(expired)),
        ("revoked token", Some(revoked)),
        ("write-only (out of scope) token", Some(write_only)),
        ("empty bearer value", Some(String::new())),
    ];
    for (label, token) in &cases {
        for uri in [
            "/api/v1/auth/me",
            "/api/v1/books",
            &format!("/api/v1/books/{}", fx.bob_book_uuid),
            &format!(
                "/api/v1/books/{}/files/{}/download",
                fx.bob_book_uuid, fx.bob_file_id
            ),
            &format!("/api/v1/books/{}/cover", fx.bob_book_uuid),
        ] {
            let (s, h, b) = get_with_auth(fx.app.clone(), uri, None, token.as_deref()).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED, "{label} on {uri}");
            assert_eq!(
                b, ref_body,
                "{label} on {uri} must match the cookie failure"
            );
            assert_eq!(
                h.get("content-type").and_then(|v| v.to_str().ok()),
                Some("application/problem+json")
            );
            let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
            assert_eq!(v["title"], "unauthenticated");
            assert_eq!(v["status"], 401);
        }
    }
    // Bearer precedence (stricter choice, fail closed): an invalid
    // bearer token does not fall back to a valid session cookie.
    let (s, _, _) = get_with_auth(
        fx.app.clone(),
        "/api/v1/auth/me",
        Some(&fx.bob_cookie),
        Some(&format!("lgl_{}", "0".repeat(64))),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::UNAUTHORIZED,
        "bad bearer + good cookie must still be 401"
    );
    // A non-Bearer Authorization scheme is likewise a hard 401.
    let res = fx
        .app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri("/api/v1/auth/me")
                .header(header::AUTHORIZATION, "Basic YWxpY2U6cHc=")
                .header(header::COOKIE, &fx.bob_cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn bearer_token_of_disabled_user_is_401() {
    let fx = file_fixture().await;
    let bob = fx.db.get_user_by_name("bob").await.unwrap();
    let (_row, token) = seed_token(&fx.db, bob.id, r#"["read"]"#, None).await;
    let (s, _, _) = get_with_auth(fx.app.clone(), "/api/v1/auth/me", None, Some(&token)).await;
    assert_eq!(s, StatusCode::OK);
    fx.db.disable_user(bob.id, true).await.unwrap();
    let (s, _, b) = get_with_auth(fx.app.clone(), "/api/v1/auth/me", None, Some(&token)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "unauthenticated");
}
