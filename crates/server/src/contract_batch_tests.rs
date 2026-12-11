//! Shelf-batch contract test.

use axum::Router;
use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_map::NONEXISTENT_UUID;
use crate::contract_spec::*;

#[tokio::test]
async fn shelf_books_batch_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // A second alice book so the batch has two distinct visible books.
    let alice_coll_id: i64 =
        sqlx::query_scalar("SELECT id FROM collections WHERE name = 'alice-priv'")
            .fetch_one(fx.db.pool())
            .await
            .unwrap();
    let second = fx
        .db
        .insert_book("Alice Second", "alice second", None, None, None, None, None)
        .await
        .unwrap();
    fx.db
        .insert_file(
            second.id,
            alice_coll_id,
            "alice2.epub",
            "alice2.epub",
            "epub",
            10,
            1,
            "fp-alice-second",
            None,
        )
        .await
        .unwrap();

    async fn create_shelf(app: Router, cookie: &str, name: &str) -> String {
        let body = serde_json::json!({"name": name}).to_string();
        let (status, _, resp) = send(
            app,
            "POST",
            "/api/v1/shelves",
            Some(cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        serde_json::from_slice::<serde_json::Value>(&resp).unwrap()["uuid"]
            .as_str()
            .unwrap()
            .to_string()
    }

    async fn shelf_books(app: Router, cookie: &str, shelf: &str) -> serde_json::Value {
        let (status, _, body) =
            get_with_cookie(app, &format!("/api/v1/shelves/{shelf}"), Some(cookie)).await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_slice(&body).unwrap()
    }

    async fn batch(
        app: Router,
        cookie: Option<&str>,
        shelf: &str,
        book_uuids: serde_json::Value,
    ) -> Resp {
        let body = serde_json::json!({"book_uuids": book_uuids}).to_string();
        send(
            app,
            "POST",
            &format!("/api/v1/shelves/{shelf}/books/batch"),
            cookie,
            None,
            Some(&body),
        )
        .await
    }

    let shelf_uuid = create_shelf(fx.app.clone(), &fx.alice_cookie, "Batch Shelf").await;
    // Happy path: two visible books in one call → 204, empty body.
    // (204 carries no schema; assert the spec declares it.)
    let (status, _, resp) = batch(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        &shelf_uuid,
        serde_json::json!([fx.alice_book_uuid, second.uuid]),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_declared_status(&spec, "post", "/api/v1/shelves/{uuid}/books/batch", status);
    assert!(resp.is_empty(), "204 carries no body");
    let detail = shelf_books(fx.app.clone(), &fx.alice_cookie, &shelf_uuid).await;
    assert_eq!(detail["book_count"], 2);
    let added: Vec<String> = detail["books"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["uuid"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(added, vec![fx.alice_book_uuid.clone(), second.uuid.clone()]);
    // Idempotent: the same batch again (and a duplicated uuid in one
    // batch) is still 204 with no duplicate rows.
    for uuids in [
        serde_json::json!([fx.alice_book_uuid, second.uuid]),
        serde_json::json!([fx.alice_book_uuid, fx.alice_book_uuid]),
    ] {
        let (status, _, resp) =
            batch(fx.app.clone(), Some(&fx.alice_cookie), &shelf_uuid, uuids).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(resp.is_empty());
    }
    let detail = shelf_books(fx.app.clone(), &fx.alice_cookie, &shelf_uuid).await;
    assert_eq!(detail["book_count"], 2);

    // All-or-nothing: one invisible (bob's book) uuid rejects the whole
    // batch 422 with zero writes (re-read proves the good book did not
    // land either). The detail is generic — it names no uuid.
    let empty_shelf = create_shelf(fx.app.clone(), &fx.alice_cookie, "Empty Shelf").await;
    let (s, h, b) = batch(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        &empty_shelf,
        serde_json::json!([fx.alice_book_uuid, fx.bob_book_uuid]),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_declared_status(&spec, "post", "/api/v1/shelves/{uuid}/books/batch", s);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_addable");
    let text = String::from_utf8_lossy(&b);
    assert!(
        !text.contains(&fx.alice_book_uuid),
        "no uuid oracle: {text}"
    );
    assert!(!text.contains(&fx.bob_book_uuid), "no uuid oracle: {text}");
    let detail = shelf_books(fx.app.clone(), &fx.alice_cookie, &empty_shelf).await;
    assert_eq!(detail["book_count"], 0);
    assert!(detail["books"].as_array().unwrap().is_empty());
    // A nonexistent uuid in the batch is the identical 422 body.
    let (s2, _, b2) = batch(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        &empty_shelf,
        serde_json::json!([fx.alice_book_uuid, NONEXISTENT_UUID]),
    )
    .await;
    assert_eq!(s2, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(b, b2, "invisible vs nonexistent batch must be identical");
    let detail = shelf_books(fx.app.clone(), &fx.alice_cookie, &empty_shelf).await;
    assert_eq!(detail["book_count"], 0);

    // 404 identity: a foreign shelf and a nonexistent shelf are the
    // identical 404 (bob's batch uses a book he can see, so only the
    // shelf check can fail).
    let (s, h, b_foreign) = batch(
        fx.app.clone(),
        Some(&fx.bob_cookie),
        &shelf_uuid,
        serde_json::json!([fx.bob_book_uuid]),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_declared_status(&spec, "post", "/api/v1/shelves/{uuid}/books/batch", s);
    let v = assert_problem(&spec, &h, &b_foreign, s);
    assert_eq!(v["title"], "not_found");
    let (s, _, b_missing) = batch(
        fx.app.clone(),
        Some(&fx.bob_cookie),
        NONEXISTENT_UUID,
        serde_json::json!([fx.bob_book_uuid]),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(
        b_foreign, b_missing,
        "foreign vs nonexistent shelf must be identical"
    );

    // Size/shape limits are 400 `invalid_input` (101 entries, empty,
    // blank entry, unknown field, wrong type).
    let shelf_uri = format!("/api/v1/shelves/{shelf_uuid}/books/batch");
    let bad_bodies = [
        serde_json::json!({"book_uuids": vec![NONEXISTENT_UUID; 101]}).to_string(),
        serde_json::json!({"book_uuids": []}).to_string(),
        serde_json::json!({"book_uuids": ["  "]}).to_string(),
        serde_json::json!({"book_uuids": [fx.alice_book_uuid], "extra": 1}).to_string(),
        serde_json::json!({"book_uuids": "x"}).to_string(),
    ];
    for body in bad_bodies {
        let (s, h, b) = send(
            fx.app.clone(),
            "POST",
            &shelf_uri,
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
        assert_declared_status(&spec, "post", "/api/v1/shelves/{uuid}/books/batch", s);
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "invalid_input");
    }

    // The served spec carries a request example for the batch body.
    let schema = &spec["components"]["schemas"]["ShelfBooksBatchRequest"];
    assert!(
        schema
            .get("example")
            .is_some_and(|e| e["book_uuids"].is_array()),
        "batch request schema must carry an example: {schema}"
    );

    // Unauthenticated is 401.
    let (s, h, b) = batch(
        fx.app,
        None,
        &shelf_uuid,
        serde_json::json!([fx.alice_book_uuid]),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_declared_status(&spec, "post", "/api/v1/shelves/{uuid}/books/batch", s);
    assert_problem(&spec, &h, &b, s);
}
