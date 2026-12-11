//! Book-patch contract test.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn book_patch_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let uri = format!("/api/v1/books/{}", fx.alice_book_uuid);
    // Alice owns her collection with write: 200 BookDetailDto-valid.
    let body = serde_json::json!({"title": "Alice Zebra Revised", "language": "de"}).to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "PATCH",
        &uri,
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "patch", "/api/v1/books/{uuid}", status, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["title"], "Alice Zebra Revised");
    assert_eq!(v["language"], "de");
    assert_eq!(v["file_name"], "alice.epub");
    // Relation edit (authors/tags/identifiers full replacement) is
    // schema-valid and round-trips through the detail response.
    let body = serde_json::json!({
        "authors": ["Contract Author"],
        "tags": ["contract-tag"],
        "identifiers": {"isbn": "978-contract-1"}
    })
    .to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "PATCH",
        &uri,
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "patch", "/api/v1/books/{uuid}", status, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["authors"], "Contract Author");
    assert_eq!(v["tags"], serde_json::json!(["contract-tag"]));
    assert_eq!(v["identifiers"]["isbn"], "978-contract-1");
    // Clearing relations (empty list/map) empties the detail fields.
    let body = serde_json::json!({"authors": [], "tags": [], "identifiers": {}}).to_string();
    let (status, _, resp) = send(
        fx.app.clone(),
        "PATCH",
        &uri,
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "patch", "/api/v1/books/{uuid}", status, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert!(v["authors"].is_null(), "cleared authors: {v}");
    assert_eq!(v["tags"], serde_json::json!([]));
    assert_eq!(v["identifiers"], serde_json::json!({}));
    // Visible but read-only (bob holds read only): 403 forbidden.
    let body = serde_json::json!({"title": "Bob Edit"}).to_string();
    let (status, headers, resp) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{}", fx.bob_book_uuid),
        Some(&fx.bob_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let v = assert_problem(&spec, &headers, &resp, status);
    assert_eq!(v["title"], "forbidden");
    // Unknown field: 400 (and wrong-typed/empty relations: 400 too).
    for body in [
        serde_json::json!({"bogus_field": "X"}).to_string(),
        serde_json::json!({"authors": "X"}).to_string(),
        serde_json::json!({"authors": [" "]}).to_string(),
    ] {
        let (s, h, b) = send(
            fx.app.clone(),
            "PATCH",
            &uri,
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_input");
    }
    // Calibre-locked title: 422 locked_field (fixture locks via SQL,
    // exactly like `app::tests`).
    sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
        .bind(r#"["title"]"#)
        .bind(fx.alice_book_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    let body = serde_json::json!({"title": "Nope"}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "PATCH",
        &uri,
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "locked_field");
    // Calibre-locked relation: same generic 422.
    sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
        .bind(r#"["tags"]"#)
        .bind(fx.alice_book_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    let body = serde_json::json!({"tags": ["locked-contract-tag"]}).to_string();
    let (s, h, b) = send(
        fx.app.clone(),
        "PATCH",
        &uri,
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "locked_field");
    // Unauthenticated is 401.
    let body = serde_json::json!({"title": "X"}).to_string();
    let (s, h, b) = send(fx.app, "PATCH", &uri, None, None, Some(&body)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}
