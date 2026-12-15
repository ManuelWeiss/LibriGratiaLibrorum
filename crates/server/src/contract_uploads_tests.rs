//! Upload contract test (spec-derived schema + status checks).

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{StatusCode, header};
use tower::ServiceExt;

use crate::contract_spec::*;
use crate::test_build::real_epub_bytes;
use crate::test_library::{alice_bob_cookies, seed_library_users};
use crate::test_support::db_app;

const BOUNDARY: &str = "----lglcontractboundary";

async fn multipart_upload(
    app: Router,
    cookie: Option<&str>,
    bytes: &[u8],
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"c.epub\"\r\nContent-Type: application/epub+zip\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let mut req = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/uploads")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        );
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
    }
    let res = app
        .oneshot(req.body(Body::from(body)).unwrap())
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

#[tokio::test]
async fn uploads_contract() {
    let (dir, db, app) = db_app(true).await;
    let (alice, _bob, _admin) = seed_library_users(&db).await;
    let lib = dir.path().join("up-lib");
    std::fs::create_dir_all(&lib).unwrap();
    let coll = db
        .create_collection(
            "up-target",
            lib.to_str().unwrap(),
            lgl_core::CollectionMode::Managed,
            false,
            None,
        )
        .await
        .unwrap();
    db.grant_access(coll.id, alice.id, "write", Some("test"))
        .await
        .unwrap();
    let (alice_cookie, _bob_cookie) = alice_bob_cookies(app.clone()).await;
    let spec = served_spec(app.clone()).await;
    let bytes = real_epub_bytes("Contract Upload", "Contract Author");
    let (s, _, body) = multipart_upload(app.clone(), Some(&alice_cookie), &bytes).await;
    assert_eq!(s, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
    assert_valid_response_body(&spec, "post", "/api/v1/uploads", s, &body);
    // Unauthenticated → 401 problem (declared status).
    let (s, h, b) = multipart_upload(app.clone(), None, &bytes).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
    // Unknown content → 400 problem.
    let (s, h, b) = multipart_upload(app, Some(&alice_cookie), b"not a book").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
}
