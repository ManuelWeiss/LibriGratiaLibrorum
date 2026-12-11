//! `file_name` fallback tests (list / search / shelf carry it).

use axum::Router;
use axum::http::StatusCode;

use crate::books::book_file_name;
use crate::test_library::file_name_fixture;
use crate::test_support::*;

#[tokio::test]
async fn book_file_name_is_first_visible_basename_on_list_search_and_shelf() {
    // Helper: basename only (never a path), empty/none -> None.
    assert_eq!(
        book_file_name(Some("deep/nested/no-metadata.epub")),
        Some("no-metadata.epub".to_string())
    );
    assert_eq!(
        book_file_name(Some("plain.epub")),
        Some("plain.epub".to_string())
    );
    assert_eq!(book_file_name(None), None);
    assert_eq!(book_file_name(Some("")), None);

    let (_dir, app, alice_cookie, bob_cookie, nometa_uuid, both_uuid) = file_name_fixture().await;

    async fn list_files(app: Router, cookie: &str) -> std::collections::BTreeMap<String, String> {
        let (s, _, body) = get_with_cookie(app, "/api/v1/books", Some(cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let mut map = std::collections::BTreeMap::new();
        for item in v["items"].as_array().unwrap() {
            assert!(item.get("file_name").is_some(), "file_name present: {item}");
            let file_name = item["file_name"].as_str().unwrap();
            assert!(
                !file_name.contains('/'),
                "file_name is a basename, never a path: {file_name}"
            );
            map.insert(
                item["title"].as_str().unwrap().to_string(),
                file_name.to_string(),
            );
        }
        map
    }

    let alice_files = list_files(app.clone(), &alice_cookie).await;
    assert_eq!(
        alice_files.get("").map(String::as_str),
        Some("no-metadata.epub"),
        "metadata-less book falls back to the basename: {alice_files:?}"
    );
    assert_eq!(
        alice_files.get("Both Worlds").map(String::as_str),
        Some("both-a.epub"),
        "alice gets her own file of the shared book: {alice_files:?}"
    );
    assert_eq!(
        alice_files.get("Zebra Tale").map(String::as_str),
        Some("zebra-tale.epub"),
        "{alice_files:?}"
    );
    let bob_files = list_files(app.clone(), &bob_cookie).await;
    assert_eq!(
        bob_files.get("Both Worlds").map(String::as_str),
        Some("both-b.epub"),
        "bob gets his own file, not the global first: {bob_files:?}"
    );
    assert_eq!(
        bob_files.get("Bob Zebra").map(String::as_str),
        Some("bob-zebra.epub"),
        "{bob_files:?}"
    );
    assert_eq!(bob_files.len(), 2, "bob sees only his books: {bob_files:?}");
    for leaked in ["both-a.epub", "no-metadata.epub", "zebra-tale.epub"] {
        assert!(
            !bob_files.values().any(|f| f == leaked),
            "invisible file {leaked} must never leak via file_name: {bob_files:?}"
        );
    }
    // Admin sees every book; the shared book's first file (by id)
    // is the alice one, inserted first.
    let (admin_h, _) = login_ok(app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&admin_h);
    let (s, _, body) = get_with_cookie(app.clone(), "/api/v1/books", Some(&admin_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let admin_both = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["title"] == "Both Worlds")
        .unwrap();
    assert_eq!(admin_both["file_name"], "both-a.epub", "admin: {v}");

    // Search carries the same filtered fallback.
    for (cookie, expected) in [
        (&alice_cookie, "zebra-tale.epub"),
        (&bob_cookie, "bob-zebra.epub"),
    ] {
        let (s, _, body) =
            get_with_cookie(app.clone(), "/api/v1/search?q=Zebra", Some(cookie)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["total"], 1, "search post-filter: {v}");
        assert_eq!(
            v["items"][0]["file_name"], expected,
            "search file_name: {v}"
        );
        assert!(
            !v["items"][0]["file_name"].as_str().unwrap().contains('/'),
            "search file_name is a basename: {v}"
        );
    }

    // Shelf detail carries the same filtered fallback.
    let body = serde_json::json!({"name": "Nometa Shelf"}).to_string();
    let (s, _, body) = send(
        app.clone(),
        "POST",
        "/api/v1/shelves",
        Some(&alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let shelf: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let shelf_uuid = shelf["uuid"].as_str().unwrap().to_string();
    for book_uuid in [nometa_uuid.as_str(), both_uuid.as_str()] {
        let body = serde_json::json!({"book_uuid": book_uuid}).to_string();
        let (s, _, _) = send(
            app.clone(),
            "POST",
            &format!("/api/v1/shelves/{shelf_uuid}/books"),
            Some(&alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
    }
    let (s, _, body) = get_with_cookie(
        app.clone(),
        &format!("/api/v1/shelves/{shelf_uuid}"),
        Some(&alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["book_count"], 2, "shelf: {v}");
    assert_eq!(v["books"][0]["title"], "", "shelf order: {v}");
    assert_eq!(
        v["books"][0]["file_name"], "no-metadata.epub",
        "metadata-less shelf item falls back to the basename: {v}"
    );
    assert_eq!(v["books"][1]["file_name"], "both-a.epub", "shelf: {v}");
}
