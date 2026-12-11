//! OPDS pagination + Basic-transport tests (app suite).

use axum::extract::connect_info::MockConnectInfo;
use axum::http::{StatusCode, header};
use std::net::SocketAddr;

use crate::app::build_router;
use crate::state::AppState;
use crate::test_extra::{collection_uuid_via_api, get_with_basic, get_with_raw_auth, seed_token};
use crate::test_files::file_fixture;
use crate::test_support::*;

#[tokio::test]
async fn opds_acquisition_pagination_filters_before_paginate() {
    let fx = file_fixture().await;
    let bob_coll = collection_uuid_via_api(fx.app.clone(), &fx.bob_cookie).await;
    // Bob's collection holds 6 visible books (see file_fixture). The
    // feed total is that post-filter count, never a global total.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{bob_coll}?limit=2&offset=0"),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        text.contains("<opensearch:totalResults>6</opensearch:totalResults>"),
        "{text}"
    );
    assert!(
        text.contains("<opensearch:startIndex>0</opensearch:startIndex>"),
        "{text}"
    );
    assert!(
        text.contains("<opensearch:itemsPerPage>2</opensearch:itemsPerPage>"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "rel=\"next\" href=\"/opds/collections/{bob_coll}?limit=2&offset=2\""
        )),
        "{text}"
    );
    assert!(!text.contains("rel=\"previous\""), "{text}");
    // Titles sort by title_sort: first page is Both Worlds + Bob Only.
    assert!(text.contains("Both Worlds"), "{text}");
    assert!(text.contains("Bob Only"), "{text}");
    assert!(
        !text.contains("Ghost Book"),
        "second page must not leak: {text}"
    );
    // Second page: disjoint slice, previous link, no next past the end.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{bob_coll}?limit=2&offset=4"),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        text.contains("<opensearch:totalResults>6</opensearch:totalResults>"),
        "{text}"
    );
    assert!(
        text.contains("<opensearch:startIndex>4</opensearch:startIndex>"),
        "{text}"
    );
    assert!(text.contains("Lying Mobi"), "{text}");
    assert!(text.contains("No Cache Cover"), "{text}");
    assert!(
        text.contains(&format!(
            "rel=\"previous\" href=\"/opds/collections/{bob_coll}?limit=2&offset=2\""
        )),
        "{text}"
    );
    assert!(
        !text.contains("rel=\"next\""),
        "last page has no next: {text}"
    );
    // Defaults (50/0) and clamping match GET /api/v1/books.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{bob_coll}?limit=9999&offset=-5"),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        text.contains("<opensearch:itemsPerPage>200</opensearch:itemsPerPage>"),
        "{text}"
    );
    assert!(
        text.contains("<opensearch:startIndex>0</opensearch:startIndex>"),
        "{text}"
    );
    // Bad pagination strings are 400 problem+json (after auth).
    let (s, h, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{bob_coll}?limit=not-a-number"),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
    // Unauthenticated beats bad pagination (401, never 400/404).
    let (s, _, _) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{bob_coll}?limit=not-a-number"),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn opds_basic_transport_policy_and_bearer() {
    let fx = file_fixture().await;
    let bob = fx.db.get_user_by_name("bob").await.unwrap();
    let (_row, token) = seed_token(&fx.db, bob.id, r#"["read"]"#, None).await;
    // Bearer works on both feeds over the HTTPS-enforced (default) app.
    let (s, _, body) = get_with_auth(fx.app.clone(), "/opds", None, Some(&token)).await;
    assert_eq!(s, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("bob-priv"));
    let bob_coll = collection_uuid_via_api(fx.app.clone(), &fx.bob_cookie).await;
    let (s, _, _) = get_with_auth(
        fx.app.clone(),
        &format!("/opds/collections/{bob_coll}"),
        None,
        Some(&token),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    // Write-only token is out of scope: identical 401.
    let (_r, write_only) = seed_token(&fx.db, bob.id, r#"["write"]"#, None).await;
    let (s, h, _) = get_with_auth(fx.app.clone(), "/opds", None, Some(&write_only)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert!(
        h.get(header::WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("Basic")
    );

    // Basic happy path (password in the fixture).
    let (s, _, body) = get_with_basic(fx.app.clone(), "/opds", "bob", "bob-password-123").await;
    assert_eq!(s, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("bob-priv"));
    let (s, _, body) = get_with_basic(
        fx.app.clone(),
        &format!("/opds/collections/{bob_coll}"),
        "bob",
        "bob-password-123",
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("Bob Only"));
    // Wrong password and garbage are the identical 401 shape.
    let (s1, h1, b1) = get_with_basic(fx.app.clone(), "/opds", "bob", "wrong-password").await;
    assert_eq!(s1, StatusCode::UNAUTHORIZED);
    let (s2, _, b2) = get_with_raw_auth(fx.app.clone(), "/opds", None, Some("Basic !!!")).await;
    assert_eq!(s2, StatusCode::UNAUTHORIZED);
    assert_eq!(b1, b2, "wrong vs malformed Basic must be identical");
    assert_eq!(
        h1.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );

    // Refused over plain HTTP by default: `https_enforced=false`
    // without the LAN opt-in, even with the correct password.
    let refused_app = {
        let state =
            AppState::with_db_and_basic(fx._dir.path().to_path_buf(), fx.db.clone(), false, false);
        build_router(state).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
    };
    let (s, _, b) = get_with_basic(refused_app, "/opds", "bob", "bob-password-123").await;
    assert_eq!(
        s,
        StatusCode::UNAUTHORIZED,
        "Basic over plain HTTP must be refused by default: {}",
        String::from_utf8_lossy(&b)
    );
    // LAN-dev opt-in re-enables Basic over HTTP.
    let lan_app = {
        let state =
            AppState::with_db_and_basic(fx._dir.path().to_path_buf(), fx.db.clone(), false, true);
        build_router(state).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
    };
    let (s, _, body) = get_with_basic(lan_app, "/opds", "bob", "bob-password-123").await;
    assert_eq!(s, StatusCode::OK, "LAN opt-in must allow Basic");
    assert!(String::from_utf8_lossy(&body).contains("bob-priv"));

    // REST keeps its contract: Basic on `/me` is still a hard 401
    // (precedence over a good cookie), Basic lives on OPDS only.
    let (s, _, _) =
        get_with_basic(fx.app.clone(), "/api/v1/auth/me", "bob", "bob-password-123").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}
