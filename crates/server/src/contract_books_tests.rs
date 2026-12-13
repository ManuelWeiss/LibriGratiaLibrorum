//! Collections/books/detail contract tests.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn collections_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/collections",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/collections", status, &body);
    let cols: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let arr = cols.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["name"], "alice-priv");
    assert_eq!(arr[0]["level"], "write");
    assert_eq!(arr[0]["book_count"], 1);
    // Fixture collections carry no owner (NULL) and alice is not an
    // admin, so the Delete button must not render.
    assert_eq!(arr[0]["owner"], false, "{cols}");
    assert!(
        arr[0].get("root_path").is_none(),
        "server filesystem root is never exposed: {arr:?}"
    );
    let (s, h, b) = get_with_cookie(fx.app, "/api/v1/collections", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
}

#[tokio::test]
async fn books_list_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (status, _, body) =
        get_with_cookie(fx.app.clone(), "/api/v1/books", Some(&fx.alice_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/books", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["items"][0]["title"], "Alice Zebra");
    // Filename fallback: basename of the first readable present file.
    assert_eq!(v["items"][0]["file_name"], "alice.epub");
    assert_eq!(v["limit"], 50);
    assert_eq!(v["offset"], 0);
    // Pagination echoes requested limit/offset exactly.
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/books?limit=1&offset=0",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/books", s, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], 1);
    assert_eq!(v["limit"], 1);
    // Unauthenticated is 401.
    let (s, h, b) = get_with_cookie(fx.app, "/api/v1/books", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}

#[tokio::test]
async fn book_detail_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let uri = format!("/api/v1/books/{}", fx.bob_book_uuid);
    let (status, _, body) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.bob_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", "/api/v1/books/{uuid}", status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["uuid"], fx.bob_book_uuid);
    assert_eq!(v["title"], "Bob Zebra");
    assert_eq!(v["authors"], "Zed Author");
    assert_eq!(v["tags"], serde_json::json!([]));
    assert_eq!(v["identifiers"], serde_json::json!({}));
    assert_eq!(v["file_name"], "bob.epub");
    assert_eq!(v["files"].as_array().unwrap().len(), 1);
    assert_eq!(v["files"][0]["filename"], "bob.epub");
    assert!(v.get("files").is_some());
    // Bob holds read only on his own collection: detail is valid and
    // `editable` is false (the single-edit PATCH gate would 403 bob).
    assert_eq!(v["editable"], false, "{v}");
    // Invisible and nonexistent are the identical 404 (deep comparison
    // lives in `authz_not_found_identical_invisible_vs_nonexistent`).
    let inv = format!("/api/v1/books/{}", fx.alice_book_uuid);
    let (s, h, b) = get_with_cookie(fx.app.clone(), &inv, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_found");
    // Unauthenticated is 401.
    let (s, h, b) = get_with_cookie(fx.app, &uri, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}
