//! Bulk-edit tests.

use axum::http::StatusCode;

use crate::test_extra::detail_json;
use crate::test_matrix::matrix_fixture;
use crate::test_support::*;

#[tokio::test]
async fn bulk_edit_is_all_or_nothing() {
    let fx = matrix_fixture().await;
    // Happy batch: both alice books updated.
    let body = serde_json::json!({
        "uuids": [fx.alice_zebra_uuid, fx.alice_second_uuid],
        "patch": {"language": "fr"}
    })
    .to_string();
    let (s, _, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["updated"], 2);
    for uuid in [&fx.alice_zebra_uuid, &fx.alice_second_uuid] {
        let v = detail_json(fx.app.clone(), uuid, &fx.alice_cookie).await;
        assert_eq!(v["language"], "fr");
    }
    // One bad uuid (bob's invisible-to-alice book) rejects the whole
    // batch: the good book is untouched (asserted via re-read).
    let body = serde_json::json!({
        "uuids": [fx.alice_zebra_uuid, fx.bob_zebra_uuid],
        "patch": {"language": "de"}
    })
    .to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "not_editable");
    let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
    assert_eq!(v["language"], "fr", "failed batch must not partially write");
    let v = detail_json(fx.app.clone(), &fx.bob_zebra_uuid, &fx.bob_cookie).await;
    assert!(v["language"].is_null(), "bob's book untouched");
    // Relation bulk happy path: writers re-read via detail.
    let body = serde_json::json!({
        "uuids": [fx.alice_zebra_uuid, fx.alice_second_uuid],
        "patch": {"tags": ["bulk-tag"], "identifiers": {"uuid": "bulk-id"}}
    })
    .to_string();
    let (s, _, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["updated"], 2);
    for uuid in [&fx.alice_zebra_uuid, &fx.alice_second_uuid] {
        let v = detail_json(fx.app.clone(), uuid, &fx.alice_cookie).await;
        assert_eq!(v["tags"], serde_json::json!(["bulk-tag"]));
        assert_eq!(v["identifiers"]["uuid"], "bulk-id");
    }
    // Relation bulk is all-or-nothing too (good book untouched).
    let body = serde_json::json!({
        "uuids": [fx.alice_zebra_uuid, fx.bob_zebra_uuid],
        "patch": {"tags": ["should-not-land"]}
    })
    .to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "not_editable");
    let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
    assert_eq!(
        v["tags"],
        serde_json::json!(["bulk-tag"]),
        "failed relation batch wrote nothing"
    );
    // A nonexistent uuid is the same generic 422 (no oracle).
    let body = serde_json::json!({
        "uuids": [fx.alice_zebra_uuid, NONEXISTENT_UUID],
        "patch": {"language": "de"}
    })
    .to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&b).unwrap()["title"],
        "not_editable"
    );
    // Locked field anywhere rejects the whole batch, zero writes.
    sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
        .bind(r#"["title"]"#)
        .bind(fx.alice_second_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    let body = serde_json::json!({
        "uuids": [fx.alice_zebra_uuid, fx.alice_second_uuid],
        "patch": {"title": "Bulk Title"}
    })
    .to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&b).unwrap()["title"],
        "locked_field"
    );
    let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
    assert_eq!(v["title"], "Alice Zebra", "locked batch wrote nothing");
    // A locked relation on any book rejects the whole batch too.
    sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
        .bind(r#"["tags"]"#)
        .bind(fx.alice_second_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    let body = serde_json::json!({
        "uuids": [fx.alice_zebra_uuid, fx.alice_second_uuid],
        "patch": {"tags": ["locked-tag"]}
    })
    .to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&b).unwrap()["title"],
        "locked_field"
    );
    let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
    assert_eq!(
        v["tags"],
        serde_json::json!(["bulk-tag"]),
        "locked relation batch wrote nothing"
    );
    // Size limits: empty and 101 are 400.
    for uuids in [
        serde_json::json!([]),
        serde_json::json!(vec![NONEXISTENT_UUID; 101]),
    ] {
        let body = serde_json::json!({"uuids": uuids, "patch": {"language": "de"}}).to_string();
        let (s, _, b) = send(
            fx.app.clone(),
            "POST",
            "/api/v1/books/bulk-edit",
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&b).unwrap()["title"],
            "invalid_input"
        );
    }
    // Unauthenticated is 401.
    let body = serde_json::json!({
        "uuids": [fx.alice_zebra_uuid],
        "patch": {"language": "de"}
    })
    .to_string();
    let (s, _, _) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/bulk-edit",
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}
