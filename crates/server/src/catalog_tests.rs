//! Collections + pagination tests.

use axum::http::StatusCode;
use lgl_core::CollectionMode;

use crate::test_library::library_fixture;
use crate::test_support::*;

#[tokio::test]
async fn collections_and_books_filtered_per_user() {
    let (_dir, _db, app) = library_fixture().await;
    let (ah, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
    let alice_cookie = cookie_from(&ah);
    let (bh, _) = login_ok(app.clone(), "bob", "bob-password-123").await;
    let bob_cookie = cookie_from(&bh);

    let (s, _, body) =
        get_with_cookie(app.clone(), "/api/v1/collections", Some(&alice_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let names: Vec<&str> = cols
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec!["alice-priv"],
        "alice sees only her collection: {cols}"
    );
    let alice_coll = cols.as_array().unwrap()[0].clone();
    assert_eq!(alice_coll["level"], "read");
    assert_eq!(
        alice_coll["book_count"], 2,
        "alice-only + both-worlds: {cols}"
    );
    assert!(
        alice_coll.get("root_path").is_none(),
        "root_path never exposed"
    );

    let (s, _, body) = get_with_cookie(app.clone(), "/api/v1/collections", Some(&bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let names: Vec<&str> = cols
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec!["bob-priv"],
        "bob must not see alice-priv: {cols}"
    );

    let (s, _, body) = get_with_cookie(app.clone(), "/api/v1/books", Some(&alice_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let books: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let titles: Vec<&str> = books["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        vec!["Alice Only", "Both Worlds"],
        "alice books: {books}"
    );
    assert_eq!(books["total"], 2, "post-filter total: {books}");

    let (s, _, body) = get_with_cookie(app.clone(), "/api/v1/books", Some(&bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let books: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let titles: Vec<&str> = books["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        vec!["Bob Only", "Both Worlds"],
        "bob books: {books}"
    );
    assert_eq!(books["total"], 2);
    // Global total would be 3; per-user totals are post-filter.
    assert_ne!(books["total"], 3);

    // Admin sees everything.
    let (admin_h, _) = login_ok(app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&admin_h);
    let (s, _, body) =
        get_with_cookie(app.clone(), "/api/v1/collections", Some(&admin_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(cols.as_array().unwrap().len(), 2, "admin sees all: {cols}");
    let (s, _, body) = get_with_cookie(app, "/api/v1/books", Some(&admin_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let books: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(books["total"], 3, "admin total: {books}");
    assert_eq!(books["items"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn books_pagination_limit_offset() {
    let (dir, db, app) = db_app(true).await;
    let user = seed_user(&db, "alice", "alice-password-123", "user").await;
    let coll = db
        .create_collection(
            "alice-priv",
            "/lib/alice",
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(coll.id, user.id, "read", Some("test"))
        .await
        .unwrap();
    for title in ["Alpha", "Beta", "Gamma"] {
        let book = db
            .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
            .await
            .unwrap();
        let raw = format!("{title}.epub");
        db.insert_file(
            book.id,
            coll.id,
            &raw,
            &raw,
            "epub",
            1,
            1,
            &format!("fp-{title}"),
            None,
        )
        .await
        .unwrap();
    }
    let _ = dir;
    let (h, _) = login_ok(app.clone(), "alice", "alice-password-123").await;
    let cookie = cookie_from(&h);
    let (s, _, body) =
        get_with_cookie(app.clone(), "/api/v1/books?limit=2&offset=0", Some(&cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let page: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(page["total"], 3);
    assert_eq!(page["limit"], 2);
    assert_eq!(page["offset"], 0);
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    let (s, _, body) =
        get_with_cookie(app.clone(), "/api/v1/books?limit=2&offset=2", Some(&cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let page: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(page["total"], 3);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    // Out-of-range values are clamped, never 400/500.
    let (s, _, body) =
        get_with_cookie(app, "/api/v1/books?limit=9999&offset=-5", Some(&cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let page: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(page["limit"], 200);
    assert_eq!(page["offset"], 0);
    assert_eq!(page["items"].as_array().unwrap().len(), 3);
}
