//! Test builders: patch helpers, the SSE reader, fixture bytes + file seeder.

use axum::Router;
use axum::http::{HeaderMap, StatusCode, header};
use tower::ServiceExt;

use crate::test_support::send;
pub(crate) async fn patch_book(
    app: Router,
    uuid: &str,
    cookie: &str,
    patch: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let body = patch.to_string();
    let (s, _, b) = send(
        app,
        "PATCH",
        &format!("/api/v1/books/{uuid}"),
        Some(cookie),
        None,
        Some(&body),
    )
    .await;
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap_or(serde_json::json!({}));
    (s, v)
}

pub(crate) async fn patch_book_bearer(
    app: Router,
    uuid: &str,
    token: &str,
    patch: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let body = patch.to_string();
    let (s, _, b) = send(
        app,
        "PATCH",
        &format!("/api/v1/books/{uuid}"),
        None,
        Some(token),
        Some(&body),
    )
    .await;
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap_or(serde_json::json!({}));
    (s, v)
}

pub(crate) async fn read_sse(
    app: Router,
    cookie: Option<&str>,
    last_event_id: Option<i64>,
    wait: std::time::Duration,
) -> (StatusCode, HeaderMap, String) {
    use http_body_util::BodyExt as _;
    let mut b = axum::http::Request::builder().uri("/api/v1/events");
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if let Some(id) = last_event_id {
        b = b.header("last-event-id", id.to_string());
    }
    let res = app
        .oneshot(b.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let mut body = res.into_body();
    let mut bytes = Vec::new();
    let deadline = std::time::Instant::now() + wait;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, body.frame()).await {
            Ok(Some(Ok(frame))) => {
                if let Ok(data) = frame.into_data() {
                    bytes.extend_from_slice(&data);
                }
            }
            Ok(Some(Err(_))) | Ok(None) => break,
            Err(_) => break,
        }
    }
    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

pub(crate) fn epub_bytes() -> Vec<u8> {
    // ZIP local-file magic is all the EPUB probe needs; the download
    // endpoint serves bytes and sniffs the head, it does not parse.
    let mut v = vec![0x50, 0x4B, 0x03, 0x04];
    v.extend_from_slice(b"epub-bytes-here");
    v.resize(2048, 0xAB);
    v
}

pub(crate) fn mobi_bytes() -> Vec<u8> {
    let mut v = vec![0u8; 512];
    v[60..64].copy_from_slice(b"BOOK");
    v[64..68].copy_from_slice(b"MOBI");
    v[100..112].copy_from_slice(b"mobi-bytes!!");
    v
}

pub(crate) fn png_bytes() -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.extend_from_slice(b"fake-png-cover-data");
    v
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn add_book(
    db: &lgl_storage::Db,
    title: &str,
    coll_id: i64,
    rel: &str,
    format: &str,
    bytes: &[u8],
    root: &std::path::Path,
    write_disk: bool,
) -> (lgl_storage::BookRow, lgl_storage::BookFileRow) {
    let book = db
        .insert_book(title, &title.to_lowercase(), None, None, None, None, None)
        .await
        .unwrap();
    let file = db
        .insert_file(
            book.id,
            coll_id,
            rel,
            rel,
            format,
            bytes.len() as i64,
            1,
            &format!("fp-{title}"),
            None,
        )
        .await
        .unwrap();
    if write_disk {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    (book, file)
}
