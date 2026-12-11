//! Extended test helpers: raw auth, SQL/outbox, detail, tokens, shelf builder.

use axum::Router;
use axum::body::to_bytes;
use axum::http::{HeaderMap, StatusCode, header};
use tower::ServiceExt;

use crate::test_support::{get_with_cookie, send};
pub(crate) async fn get_with_raw_auth(
    app: Router,
    uri: &str,
    cookie: Option<&str>,
    authorization: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut b = axum::http::Request::builder().uri(uri);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if let Some(a) = authorization {
        b = b.header(header::AUTHORIZATION, a);
    }
    let res = app
        .oneshot(b.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, headers, body)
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
