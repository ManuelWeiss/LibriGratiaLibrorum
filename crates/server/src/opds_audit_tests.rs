//! OPDS audit pins: link-target Basic auth, no secret/state leakage,
//! cross-user token opacity, stable pagination (plan §12 item 2).

use axum::extract::connect_info::MockConnectInfo;
use axum::http::{StatusCode, header};
use std::net::SocketAddr;

use crate::app::build_router;
use crate::state::AppState;
use crate::test_build::{epub_bytes, png_bytes};
use crate::test_extra::{
    collection_uuid_via_api, get_with_basic, get_with_raw_auth, make_shelf, seed_state, seed_token,
};
use crate::test_files::file_fixture;
use crate::test_support::*;

#[tokio::test]
async fn opds_link_targets_accept_basic_and_bearer() {
    let fx = file_fixture().await;
    let bob = fx.db.get_user_by_name("bob").await.unwrap();
    let (_row, token) = seed_token(&fx.db, bob.id, r#"["read"]"#, None).await;
    let dl = format!(
        "/api/v1/books/{}/files/{}/download",
        fx.bob_book_uuid, fx.bob_file_id
    );
    let cover = format!("/api/v1/books/{}/cover", fx.bob_book_uuid);

    // Basic follows the OPDS link exactly like the cookie does:
    // identical bytes, sniffed MIME, attachment disposition.
    let (s, h, body) = get_with_basic(fx.app.clone(), &dl, "bob", "bob-password-123").await;
    assert_eq!(
        s,
        StatusCode::OK,
        "basic download: {}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(body, epub_bytes());
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/epub+zip")
    );
    let (s, h, body) = get_with_basic(fx.app.clone(), &cover, "bob", "bob-password-123").await;
    assert_eq!(
        s,
        StatusCode::OK,
        "basic cover: {}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(body, png_bytes());
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    // Bearer keeps working on both targets (unchanged).
    let (s, _, body) = get_with_auth(fx.app.clone(), &dl, None, Some(&token)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, epub_bytes());
    let (s, _, body) = get_with_auth(fx.app.clone(), &cover, None, Some(&token)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, png_bytes());

    // Wrong-password Basic is the identical 401, with a challenge.
    let (s1, h1, b1) = get_with_basic(fx.app.clone(), &dl, "bob", "wrong-password").await;
    assert_eq!(s1, StatusCode::UNAUTHORIZED);
    let (s2, _, b2) = get_with_raw_auth(fx.app.clone(), &dl, None, Some("Basic !!!")).await;
    assert_eq!(s2, StatusCode::UNAUTHORIZED);
    assert_eq!(b1, b2, "wrong vs malformed Basic identical");
    assert_eq!(
        h1.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
    assert!(
        h1.get(header::WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("Basic"),
        "link-target 401 carries the OPDS challenge"
    );
    // Unknown user and disabled account are the same body.
    let (s, _, b) = get_with_basic(fx.app.clone(), &dl, "ghost", "bob-password-123").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(b, b1);

    // Cross-user Basic on a download is the identical 404 as detail.
    let (_, _, detail_404) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.bob_cookie),
    )
    .await;
    let alice_dl = format!(
        "/api/v1/books/{}/files/{}/download",
        fx.alice_book_uuid, fx.alice_file_id
    );
    let (s, _, b) = get_with_basic(fx.app.clone(), &alice_dl, "bob", "bob-password-123").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(b, detail_404);
    // Basic precedence: bad Basic + good cookie still fails closed.
    let encoded = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode("bob:wrong-password")
    };
    let (s, _, _) = get_with_raw_auth(
        fx.app.clone(),
        &dl,
        Some(&fx.bob_cookie),
        Some(&format!("Basic {encoded}")),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // JSON REST keeps its contract: Basic on detail is still 401.
    let (s, _, _) = get_with_basic(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.bob_book_uuid),
        "bob",
        "bob-password-123",
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "Basic must stay off JSON REST");

    // Transport guard applies on the link targets too: plain HTTP
    // without the LAN opt-in refuses even the correct password.
    let refused_app = {
        let state =
            AppState::with_db_and_basic(fx._dir.path().to_path_buf(), fx.db.clone(), false, false);
        build_router(state).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
    };
    let (s, _, _) = get_with_basic(refused_app, &dl, "bob", "bob-password-123").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let lan_app = {
        let state =
            AppState::with_db_and_basic(fx._dir.path().to_path_buf(), fx.db.clone(), false, true);
        build_router(state).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
    };
    let (s, _, body) = get_with_basic(lan_app, &dl, "bob", "bob-password-123").await;
    assert_eq!(s, StatusCode::OK, "LAN opt-in must allow Basic on links");
    assert_eq!(body, epub_bytes());

    // A write-only token still cannot use OPDS links.
    let (_wrow, write_only) = seed_token(&fx.db, bob.id, r#"["write"]"#, None).await;
    let (s, _, _) = get_with_auth(fx.app.clone(), &dl, None, Some(&write_only)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn opds_feeds_carry_no_secrets_paths_or_user_state() {
    let fx = file_fixture().await;
    let bob = fx.db.get_user_by_name("bob").await.unwrap();
    let (_row, token) = seed_token(&fx.db, bob.id, r#"["read"]"#, None).await;
    // Bob's per-user state (rating + progress) exists for the REST
    // surface; OPDS must not surface it — his or anyone else's.
    seed_state(
        &fx.db,
        bob.id,
        fx.db.get_book_by_uuid(&fx.bob_book_uuid).await.unwrap().id,
        9,
        r#"{"v":1,"percent":77.5,"cfi":"epubcfi(/6/4!/4/2:0)"}"#,
        "2026-12-14 00:00:00",
    )
    .await;
    // A shelf of his own plus the data-dir path: neither may leak.
    let shelf = make_shelf(
        fx.app.clone(),
        &fx.bob_cookie,
        "SecretShelfName",
        &fx.bob_book_uuid,
    )
    .await;
    let root = fx._dir.path().to_str().unwrap().to_string();

    let bob_coll = collection_uuid_via_api(fx.app.clone(), &fx.bob_cookie).await;
    let mut texts: Vec<String> = Vec::new();
    for uri in [
        "/opds".to_string(),
        format!("/opds/collections/{bob_coll}"),
        "/opds/opensearch.xml".to_string(),
    ] {
        let (s, _, body) = get_with_auth(fx.app.clone(), &uri, None, Some(&token)).await;
        assert_eq!(s, StatusCode::OK, "{uri}");
        texts.push(String::from_utf8_lossy(&body).into_owned());
    }
    for text in &texts {
        assert!(!text.contains(&token), "token must never be echoed: {text}");
        assert!(!text.contains("lgl_"), "no token material in feeds: {text}");
        assert!(
            !text.contains("bob-password-123"),
            "password must never appear: {text}"
        );
        assert!(
            !text.contains(&root),
            "filesystem root must not leak: {text}"
        );
        assert!(
            !text.contains("lib-bob"),
            "collection root must not leak: {text}"
        );
        assert!(!text.contains("root_path"), "no root_path field: {text}");
        assert!(
            !text.contains("sub/bob.epub"),
            "relative path must not leak: {text}"
        );
        assert!(!text.contains("user_rating"), "no user rating: {text}");
        assert!(!text.contains("source_rating"), "no source rating: {text}");
        assert!(!text.contains("percent"), "no progress percent: {text}");
        assert!(!text.contains("epubcfi"), "no progress locator: {text}");
        assert!(
            !text.contains("SecretShelfName"),
            "shelves are not an OPDS surface: {text}"
        );
        assert!(!text.contains(&shelf), "shelf uuid must not leak: {text}");
        assert!(!text.contains("Progress"), "no progress field: {text}");
    }
    // The acquisition entry still carries its public identifiers and
    // a basename-only file title, and stays valid HTTP authz-wise.
    let text = &texts[1];
    assert!(text.contains("Bob Only"), "bob entry: {text}");
    assert!(text.contains("bob.epub"), "basename link title: {text}");
    assert!(text.contains(&fx.bob_book_uuid), "public uuid: {text}");
}

#[tokio::test]
async fn opds_token_cross_user_is_opaque() {
    let fx = file_fixture().await;
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    let bob = fx.db.get_user_by_name("bob").await.unwrap();
    let (_ra, alice_tok) = seed_token(&fx.db, alice.id, r#"["read"]"#, None).await;
    let (_rb, bob_tok) = seed_token(&fx.db, bob.id, r#"["read"]"#, None).await;
    let alice_coll = collection_uuid_via_api(fx.app.clone(), &fx.alice_cookie).await;
    let bob_coll = collection_uuid_via_api(fx.app.clone(), &fx.bob_cookie).await;

    // Alice's token on Bob's collection is the identical 404 as a
    // nonexistent collection (no existence oracle either way).
    let (s1, _, b1) = get_with_auth(
        fx.app.clone(),
        &format!("/opds/collections/{bob_coll}"),
        None,
        Some(&alice_tok),
    )
    .await;
    let (s2, _, b2) = get_with_auth(
        fx.app.clone(),
        "/opds/collections/00000000-0000-7000-8000-000000000000",
        None,
        Some(&alice_tok),
    )
    .await;
    assert_eq!(s1, StatusCode::NOT_FOUND);
    assert_eq!(s2, StatusCode::NOT_FOUND);
    assert_eq!(b1, b2);
    // Each token sees exactly its own navigation feed.
    let (s, _, body) = get_with_auth(fx.app.clone(), "/opds", None, Some(&alice_tok)).await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        text.contains("alice-priv") && !text.contains("bob-priv"),
        "{text}"
    );
    assert!(text.contains(&format!("/opds/collections/{alice_coll}")));
    let (s, _, body) = get_with_auth(fx.app.clone(), "/opds", None, Some(&bob_tok)).await;
    assert_eq!(s, StatusCode::OK);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(
        text.contains("bob-priv") && !text.contains("alice-priv"),
        "{text}"
    );
    assert!(text.contains(&format!("/opds/collections/{bob_coll}")));
    // Revoked alice token is the shared 401 on nav, acquisition,
    // opensearch, download and cover (no per-surface oracle).
    let alice_id = fx.db.list_user_tokens(alice.id).await.unwrap()[0].id;
    fx.db.revoke_token(alice_id).await.unwrap();
    for uri in [
        "/opds".to_string(),
        format!("/opds/collections/{alice_coll}"),
        "/opds/opensearch.xml".to_string(),
        format!(
            "/api/v1/books/{}/files/{}/download",
            fx.alice_book_uuid, fx.alice_file_id
        ),
        format!("/api/v1/books/{}/cover", fx.alice_book_uuid),
    ] {
        let (s, _, _) = get_with_auth(fx.app.clone(), &uri, None, Some(&alice_tok)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{uri}");
    }
}

#[tokio::test]
async fn opds_pagination_walk_is_stable_and_disjoint() {
    let fx = file_fixture().await;
    let bob_coll = collection_uuid_via_api(fx.app.clone(), &fx.bob_cookie).await;
    // Full page (default limit) is the reference ordering.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/opds/collections/{bob_coll}"),
        Some(&fx.bob_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let full_text = String::from_utf8_lossy(&body).into_owned();
    let full: Vec<&str> = entry_titles(&full_text);
    assert_eq!(full.len(), 6, "fixture bob books: {full_text}");
    // Walk every page with limit=2; titles must be disjoint, in the
    // same order, and union to the full list.
    let mut walked: Vec<String> = Vec::new();
    let mut offset = 0;
    loop {
        let (s, _, body) = get_with_cookie(
            fx.app.clone(),
            &format!("/opds/collections/{bob_coll}?limit=2&offset={offset}"),
            Some(&fx.bob_cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let text = String::from_utf8_lossy(&body).into_owned();
        let titles = entry_titles(&text);
        for t in &titles {
            assert!(
                !walked.iter().any(|w| w == t),
                "duplicate across pages: {t}"
            );
            walked.push(t.to_string());
        }
        if !text.contains("rel=\"next\"") {
            break;
        }
        offset += 2;
        assert!(offset < 20, "walk must terminate: {offset}");
    }
    assert_eq!(
        walked.iter().map(String::as_str).collect::<Vec<_>>(),
        full,
        "walk order must equal full-page order"
    );
}

fn entry_titles(feed: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for line in feed.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("<dc:title>")
            && let Some(title) = rest.strip_suffix("</dc:title>")
        {
            out.push(title);
        }
    }
    out
}
