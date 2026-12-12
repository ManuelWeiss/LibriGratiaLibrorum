//! Test HTTP client for the contract suite.

use axum::Router;
use axum::http::{HeaderMap, StatusCode, header};

use crate::test_build::{events_response, sse_text};
use crate::test_support::{send as support_send, send_with_authorization};

pub(crate) type Resp = (StatusCode, HeaderMap, Vec<u8>);

pub(crate) async fn send(
    app: Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    bearer: Option<&str>,
    body: Option<&str>,
) -> Resp {
    support_send(app, method, uri, cookie, bearer, body).await
}

pub(crate) async fn send_with_raw_auth(
    app: Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    authorization: Option<&str>,
    body: Option<&str>,
) -> Resp {
    send_with_authorization(app, method, uri, cookie, authorization, body).await
}

pub(crate) async fn get(app: Router, uri: &str) -> Resp {
    send(app, "GET", uri, None, None, None).await
}

pub(crate) async fn get_with_cookie(app: Router, uri: &str, cookie: Option<&str>) -> Resp {
    send(app, "GET", uri, cookie, None, None).await
}

pub(crate) fn content_type(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

pub(crate) async fn read_sse(
    app: Router,
    cookie: Option<&str>,
    last_event_id: Option<i64>,
    wait: std::time::Duration,
) -> String {
    let (status, headers, body) = events_response(app, cookie, last_event_id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get("content-type").and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
    // Stop once the expected event has arrived.
    sse_text(body, wait, Some("book.metadata_edited")).await
}
