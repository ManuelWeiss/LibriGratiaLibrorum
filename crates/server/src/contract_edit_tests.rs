//! Book-patch contract test.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_http::*;
use crate::contract_spec::*;

#[tokio::test]
async fn book_patch_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let uri = format!("/api/v1/books/{}", fx.alice_book_uuid);
    // Alice owns her collection with write: 200 BookDetailDto-valid.
    let v = patch_ok(
        &spec,
        fx.app.clone(),
        &uri,
        Some(&fx.alice_cookie),
        &serde_json::json!({"title": "Alice Zebra Revised", "language": "de"}),
    )
    .await;
    assert_eq!(v["title"], "Alice Zebra Revised");
    assert_eq!(v["language"], "de");
    assert_eq!(v["file_name"], "alice.epub");
    // Alice holds write on her collection: the PATCH detail response
    // carries `editable: true` (the GET detail reports the same).
    assert_eq!(v["editable"], true, "{v}");
    // Relation edit (authors/tags/identifiers full replacement) is
    // schema-valid and round-trips through the detail response.
    let v = patch_ok(
        &spec,
        fx.app.clone(),
        &uri,
        Some(&fx.alice_cookie),
        &serde_json::json!({
            "authors": ["Contract Author"],
            "tags": ["contract-tag"],
            "identifiers": {"isbn": "978-contract-1"}
        }),
    )
    .await;
    assert_eq!(
        v["authors"],
        serde_json::json!([{"name": "Contract Author", "sort": "Author Contract"}])
    );
    assert_eq!(v["tags"], serde_json::json!(["contract-tag"]));
    assert_eq!(v["identifiers"]["isbn"], "978-contract-1");
    // Clearing relations (empty list/map) empties the detail fields.
    let v = patch_ok(
        &spec,
        fx.app.clone(),
        &uri,
        Some(&fx.alice_cookie),
        &serde_json::json!({"authors": [], "tags": [], "identifiers": {}}),
    )
    .await;
    assert_eq!(v["authors"], serde_json::json!([]), "cleared authors: {v}");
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
    lock_book(&fx.db, fx.alice_book_id, r#"["title"]"#).await;
    patch_problem(
        &spec,
        fx.app.clone(),
        &uri,
        Some(&fx.alice_cookie),
        &serde_json::json!({"title": "Nope"}),
        StatusCode::UNPROCESSABLE_ENTITY,
        "locked_field",
    )
    .await;
    // Calibre-locked relation: same generic 422.
    lock_book(&fx.db, fx.alice_book_id, r#"["tags"]"#).await;
    patch_problem(
        &spec,
        fx.app.clone(),
        &uri,
        Some(&fx.alice_cookie),
        &serde_json::json!({"tags": ["locked-contract-tag"]}),
        StatusCode::UNPROCESSABLE_ENTITY,
        "locked_field",
    )
    .await;
    // Unauthenticated is 401.
    let body = serde_json::json!({"title": "X"}).to_string();
    let (s, h, b) = send(fx.app, "PATCH", &uri, None, None, Some(&body)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}
