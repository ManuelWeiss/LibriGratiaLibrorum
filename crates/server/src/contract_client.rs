//! Test HTTP client for the contract suite.

use axum::Router;
use axum::body::to_bytes;
use axum::http::{HeaderMap, StatusCode, header};
use tower::ServiceExt;

pub(crate) type Resp = (StatusCode, HeaderMap, Vec<u8>);

pub(crate) async fn send(
    app: Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    bearer: Option<&str>,
    body: Option<&str>,
) -> Resp {
    let mut b = axum::http::Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if let Some(t) = bearer {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    if body.is_some() {
        b = b.header(header::CONTENT_TYPE, "application/json");
    }
    let wire = body.map_or_else(axum::body::Body::empty, |s| {
        axum::body::Body::from(s.to_string())
    });
    let res = app.oneshot(b.body(wire).unwrap()).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

pub(crate) async fn send_with_raw_auth(
    app: Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    authorization: Option<&str>,
    body: Option<&str>,
) -> Resp {
    let mut b = axum::http::Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if let Some(a) = authorization {
        b = b.header(header::AUTHORIZATION, a);
    }
    if body.is_some() {
        b = b.header(header::CONTENT_TYPE, "application/json");
    }
    let wire = body.map_or_else(axum::body::Body::empty, |s| {
        axum::body::Body::from(s.to_string())
    });
    let res = app.oneshot(b.body(wire).unwrap()).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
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
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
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
                    // Stop once the expected event has arrived.
                    bytes.extend_from_slice(&data);
                    if String::from_utf8_lossy(&bytes).contains("book.metadata_edited") {
                        break;
                    }
                }
            }
            Ok(Some(Err(_))) | Ok(None) => break,
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
