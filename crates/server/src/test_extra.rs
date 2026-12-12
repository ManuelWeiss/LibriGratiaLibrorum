//! Extended test helpers: raw auth, SQL/outbox, detail, tokens, shelf builder.

use axum::Router;
use axum::http::{HeaderMap, StatusCode};

use crate::test_support::{get_with_cookie, send, send_with_authorization};
pub(crate) async fn get_with_raw_auth(
    app: Router,
    uri: &str,
    cookie: Option<&str>,
    authorization: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    send_with_authorization(app, "GET", uri, cookie, authorization, None).await
}

pub(crate) async fn collection_uuid_via_api(app: Router, cookie: &str) -> String {
    let (s, _, body) = get_with_cookie(app, "/api/v1/collections", Some(cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
    cols.as_array().unwrap()[0]["uuid"]
        .as_str()
        .unwrap()
        .to_string()
}

pub(crate) async fn outbox_max(db: &lgl_storage::Db) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT COALESCE(MAX(id), 0) FROM outbox")
        .fetch_one(db.pool())
        .await
        .unwrap()
}

pub(crate) async fn book_id_by_uuid(db: &lgl_storage::Db, uuid: &str) -> i64 {
    sqlx::query_scalar("SELECT id FROM books WHERE uuid = ?")
        .bind(uuid)
        .fetch_one(db.pool())
        .await
        .unwrap()
}

pub(crate) async fn seed_state(
    db: &lgl_storage::Db,
    user: i64,
    book_id: i64,
    rating: i64,
    progress: &str,
    updated_at: &str,
) {
    sqlx::query(
        "INSERT INTO user_book_state (user_id, book_id, status, rating, progress_json, updated_at)
             VALUES (?, ?, 'reading', ?, ?, ?)",
    )
    .bind(user)
    .bind(book_id)
    .bind(rating)
    .bind(progress)
    .bind(updated_at)
    .execute(db.pool())
    .await
    .unwrap();
}

pub(crate) async fn outbox_count(db: &lgl_storage::Db, topic: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM outbox WHERE topic = ?")
        .bind(topic)
        .fetch_one(db.pool())
        .await
        .unwrap()
}

pub(crate) async fn detail_json(app: Router, uuid: &str, cookie: &str) -> serde_json::Value {
    let (s, _, body) = get_with_cookie(app, &format!("/api/v1/books/{uuid}"), Some(cookie)).await;
    assert_eq!(s, StatusCode::OK);
    serde_json::from_slice(&body).unwrap()
}

pub(crate) async fn seed_token(
    db: &lgl_storage::Db,
    user_id: i64,
    scopes: &str,
    expires_at: Option<&str>,
) -> (lgl_storage::TokenRow, String) {
    let (presented, prefix, token_hash) = lgl_auth::mint_token();
    let row = db
        .create_token(user_id, "test", &prefix, &token_hash, scopes, expires_at)
        .await
        .unwrap();
    (row, presented)
}

pub(crate) async fn get_with_basic(
    app: Router,
    uri: &str,
    username: &str,
    password: &str,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    use base64::Engine as _;
    let encoded =
        base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
    get_with_raw_auth(app, uri, None, Some(&format!("Basic {encoded}"))).await
}

pub(crate) async fn pin_updated_at(db: &lgl_storage::Db, book_id: i64, ts: &str) {
    sqlx::query("UPDATE books SET updated_at = ? WHERE id = ?")
        .bind(ts)
        .bind(book_id)
        .execute(db.pool())
        .await
        .unwrap();
}

/// GET a JSON endpoint and parse the body (asserting 200).
pub(crate) async fn get_json(app: Router, uri: &str, cookie: Option<&str>) -> serde_json::Value {
    let (s, _, body) = get_with_cookie(app, uri, cookie).await;
    assert_eq!(s, StatusCode::OK);
    serde_json::from_slice(&body).unwrap()
}

/// `GET /api/v1/search?q={q}` as parsed JSON (asserting 200).
pub(crate) async fn search_json(app: Router, q: &str, cookie: Option<&str>) -> serde_json::Value {
    get_json(app, &format!("/api/v1/search?q={q}"), cookie).await
}

/// The one normal search-single-hit verdict both the app and contract
/// search suites pin (post-filter total 1, one item, that title).
pub(crate) fn assert_single_hit(v: &serde_json::Value, title: &str) {
    assert_eq!(v["total"], 1, "post-filter total: {v}");
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["items"][0]["title"], title);
}

/// Assert a `problem+json` response body carries `title`.
pub(crate) fn assert_problem_title(headers: &axum::http::HeaderMap, body: &[u8], title: &str) {
    assert_eq!(
        headers.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
    let v: serde_json::Value = serde_json::from_slice(body).unwrap();
    assert_eq!(v["title"], title);
}

/// The shared `Zebra Nights` fixture book in the given collection.
pub(crate) async fn add_zebra_nights(db: &lgl_storage::Db, coll_id: i64) -> lgl_storage::BookRow {
    let zed = db.ensure_author("Zed Author").await.unwrap();
    let extra = db
        .insert_book("Zebra Nights", "zebra nights", None, None, None, None, None)
        .await
        .unwrap();
    db.link_author(extra.id, zed, 0).await.unwrap();
    let raw = format!("{}.epub", extra.uuid);
    db.insert_file(extra.id, coll_id, &raw, &raw, "epub", 10, 1, "fp-zn", None)
        .await
        .unwrap();
    extra
}

/// A second present file on `book_id` (+ the original file's id).
pub(crate) async fn second_present_file(
    db: &lgl_storage::Db,
    book_id: i64,
    coll_id: i64,
    fingerprint: &str,
) -> (lgl_storage::BookFileRow, i64) {
    let second = db
        .insert_file(
            book_id,
            coll_id,
            "zebra-extra.epub",
            "zebra-extra.epub",
            "epub",
            10,
            1,
            fingerprint,
            None,
        )
        .await
        .unwrap();
    let first_id: i64 =
        sqlx::query_scalar("SELECT id FROM book_files WHERE book_id = ? AND id != ?")
            .bind(book_id)
            .bind(second.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    (second, first_id)
}

/// POST one book to a shelf; returns (status, body bytes).
pub(crate) async fn add_to_shelf(
    app: Router,
    shelf: &str,
    cookie: Option<&str>,
    book: &str,
) -> (StatusCode, Vec<u8>) {
    let body = serde_json::json!({"book_uuid": book}).to_string();
    let (s, _, b) = send(
        app,
        "POST",
        &format!("/api/v1/shelves/{shelf}/books"),
        cookie,
        None,
        Some(&body),
    )
    .await;
    (s, b)
}

/// DELETE `uri` and assert `expected`.
pub(crate) async fn delete_expect(
    app: Router,
    uri: &str,
    cookie: Option<&str>,
    expected: StatusCode,
) {
    let (s, _, _) = send(app, "DELETE", uri, cookie, None, None).await;
    assert_eq!(s, expected, "{uri}");
}

pub(crate) async fn make_shelf(app: Router, cookie: &str, name: &str, book: &str) -> String {
    let body = serde_json::json!({"name": name}).to_string();
    let (s, _, b) = send(
        app.clone(),
        "POST",
        "/api/v1/shelves",
        Some(cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let shelf = serde_json::from_slice::<serde_json::Value>(&b).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_string();
    let body = serde_json::json!({"book_uuid": book}).to_string();
    let (s, _, _) = send(
        app,
        "POST",
        &format!("/api/v1/shelves/{shelf}/books"),
        Some(cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    shelf
}
