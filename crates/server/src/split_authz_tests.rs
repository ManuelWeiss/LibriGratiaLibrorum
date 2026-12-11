//! Split authz tests (app suite).

use axum::Router;
use axum::http::StatusCode;

use crate::test_extra::{book_id_by_uuid, detail_json, outbox_count};
use crate::test_matrix::matrix_fixture;
use crate::test_support::*;

#[tokio::test]
async fn split_authz_zero_writes() {
    let fx = matrix_fixture().await;
    let zebra_id = book_id_by_uuid(&fx.db, &fx.alice_zebra_uuid).await;
    // Two present files on zebra so both valid and invalid splits
    // are reachable.
    let f2 = fx
        .db
        .insert_file(
            zebra_id,
            fx.alice_coll_id,
            "zebra-extra.epub",
            "zebra-extra.epub",
            "epub",
            10,
            1,
            "fp-split-authz-extra",
            None,
        )
        .await
        .unwrap();
    let f1_id: i64 = sqlx::query_scalar("SELECT id FROM book_files WHERE book_id = ? AND id != ?")
        .bind(zebra_id)
        .bind(f2.id)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let split = async |app: Router, uuid: &str, cookie: Option<&str>, ids: serde_json::Value| {
        let body = serde_json::json!({"file_ids": ids}).to_string();
        send(
            app,
            "POST",
            &format!("/api/v1/books/{uuid}/split"),
            cookie,
            None,
            Some(&body),
        )
        .await
    };
    // Bob (invisible book, read-only) cannot split alice's book —
    // generic 422, zero writes (file counts + audit unchanged).
    let (s, _, b) = split(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        Some(&fx.bob_cookie),
        serde_json::json!([f2.id]),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "not_editable");
    let src = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
    assert_eq!(
        src["files"].as_array().unwrap().len(),
        2,
        "rejected split moved nothing"
    );
    assert_eq!(outbox_count(&fx.db, "book.split").await, 0);
    // Nonexistent source is the same generic 422.
    let (s, _, b2) = split(
        fx.app.clone(),
        NONEXISTENT_UUID,
        Some(&fx.alice_cookie),
        serde_json::json!([f2.id]),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(b, b2, "invisible and nonexistent splits are identical");
    // Unknown / foreign / missing file ids are the same generic 422.
    let bob_file: i64 = sqlx::query_scalar(
        "SELECT bf.id FROM book_files bf
             JOIN books b ON b.id = bf.book_id
             WHERE b.uuid = ? ORDER BY bf.id LIMIT 1",
    )
    .bind(&fx.bob_zebra_uuid)
    .fetch_one(fx.db.pool())
    .await
    .unwrap();
    for ids in [
        serde_json::json!([999999]),
        serde_json::json!([bob_file]),
        serde_json::json!([f1_id, f2.id]),
    ] {
        let (s, _, _) = split(
            fx.app.clone(),
            &fx.alice_zebra_uuid,
            Some(&fx.alice_cookie),
            ids,
        )
        .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(outbox_count(&fx.db, "book.split").await, 0);
    // A missing file cannot be split (only `present` files move).
    fx.db.mark_missing(&[f2.id]).await.unwrap();
    let (s, _, _) = split(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        Some(&fx.alice_cookie),
        serde_json::json!([f2.id]),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    // Restore + read-only block: bob cannot split his own
    // read-only book even though it is visible to him.
    fx.db.set_file_present(f2.id).await.unwrap();
    // Bob cannot split his own read-only book either (his book is
    // visible to him but has no writable collection; its only file
    // also cannot be the last file left — both fail 422).
    let (s, _, _) = split(
        fx.app.clone(),
        &fx.bob_zebra_uuid,
        Some(&fx.bob_cookie),
        serde_json::json!([bob_file]),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    // Empty list is 400; unauthenticated is 401.
    let (s, _, _) = split(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        Some(&fx.alice_cookie),
        serde_json::json!([]),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _, _) = split(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        None,
        serde_json::json!([f2.id]),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(outbox_count(&fx.db, "book.split").await, 0);
}
