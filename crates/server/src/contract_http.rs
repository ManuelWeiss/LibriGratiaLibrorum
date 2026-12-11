//! Contract-suite request helpers: PATCH/POST wrappers + OPDS fetch.

use axum::Router;
use axum::http::StatusCode;

use crate::contract_client::send;
use crate::contract_spec::{assert_declared_status, assert_problem, assert_valid_response_body};

/// PATCH one book and assert the happy-path 200 body validates;
/// returns the parsed body.
pub(crate) async fn patch_ok(
    spec: &serde_json::Value,
    app: Router,
    uri: &str,
    cookie: Option<&str>,
    patch: &serde_json::Value,
) -> serde_json::Value {
    send_json_ok(
        spec,
        app,
        "patch",
        "/api/v1/books/{uuid}",
        uri,
        cookie,
        patch,
    )
    .await
}

/// PATCH one book and assert the given failure status + problem title.
pub(crate) async fn patch_problem(
    spec: &serde_json::Value,
    app: Router,
    uri: &str,
    cookie: Option<&str>,
    patch: &serde_json::Value,
    status: StatusCode,
    title: &str,
) -> serde_json::Value {
    send_json_problem(spec, app, "PATCH", uri, cookie, patch, status, title).await
}

/// Send a JSON `body` and assert the happy-path 200 body validates
/// against the served schema; returns the parsed body.
pub(crate) async fn send_json_ok(
    spec: &serde_json::Value,
    app: Router,
    method: &str,
    path: &str,
    uri: &str,
    cookie: Option<&str>,
    body: &serde_json::Value,
) -> serde_json::Value {
    let text = body.to_string();
    let wire = method.to_ascii_uppercase();
    let (status, _, resp) = send(app, &wire, uri, cookie, None, Some(&text)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(spec, method, path, status, &resp);
    serde_json::from_slice(&resp).unwrap()
}

/// Send a JSON `body` and assert it fails with `status` + problem
/// `title`; returns the parsed problem body.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_json_problem(
    spec: &serde_json::Value,
    app: Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    body: &serde_json::Value,
    status: StatusCode,
    title: &str,
) -> serde_json::Value {
    let text = body.to_string();
    let (s, h, b) = send(app, method, uri, cookie, None, Some(&text)).await;
    assert_eq!(s, status, "body was {text}");
    let v = assert_problem(spec, &h, &b, s);
    assert_eq!(v["title"], title);
    v
}

/// GET one OPDS collection feed, asserting 200 + declared status, and
/// return the feed text.
pub(crate) async fn opds_collection_text(
    spec: &serde_json::Value,
    app: Router,
    collection_uuid: &str,
    cookie: Option<&str>,
) -> String {
    let (status, _, body) = crate::contract_client::get_with_cookie(
        app,
        &format!("/opds/collections/{collection_uuid}"),
        cookie,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_declared_status(spec, "get", "/opds/collections/{uuid}", status);
    String::from_utf8_lossy(&body).into_owned()
}
