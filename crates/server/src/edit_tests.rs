//! Single-book edit tests.

use axum::http::StatusCode;

use crate::test_build::{patch_book, patch_book_bearer};
use crate::test_extra::{detail_json, seed_token};
use crate::test_matrix::matrix_fixture;
use crate::test_support::*;

#[tokio::test]
async fn single_edit_locked_readonly_and_invisible() {
    let fx = matrix_fixture().await;
    // Happy path: title edit recomputes title_sort.
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({"title": "The Alice Zebra Revised", "language": "de"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["title"], "The Alice Zebra Revised");
    assert_eq!(v["title_sort"], "alice zebra revised, the");
    assert_eq!(v["language"], "de");
    assert_eq!(v["files"].as_array().unwrap().len(), 1);
    let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
    assert_eq!(v["title"], "The Alice Zebra Revised");
    // Outbox audit event landed.
    let pending = fx.db.outbox_claim(10, 60, "audit-check").await.unwrap();
    assert!(
        pending.iter().any(|r| r.topic == "book.metadata_edited"),
        "edit must be audited via the outbox: {pending:?}"
    );
    // Relation edits: full replacement of authors/tags/identifiers.
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({
            "authors": ["Alice Author", "Zed Author"],
            "tags": ["zebra", "safari"],
            "identifiers": {"isbn": "978-0000000001", "lccn": "abc-1"}
        }),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["authors"], "Alice Author, Zed Author");
    assert_eq!(v["tags"], serde_json::json!(["safari", "zebra"]));
    assert_eq!(v["identifiers"]["isbn"], "978-0000000001");
    assert_eq!(v["identifiers"]["lccn"], "abc-1");
    assert_eq!(v["identifiers"].as_object().unwrap().len(), 2);
    let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
    assert_eq!(v["authors"], "Alice Author, Zed Author");
    assert_eq!(v["tags"], serde_json::json!(["safari", "zebra"]));
    assert_eq!(v["identifiers"]["isbn"], "978-0000000001");
    // Scalar patch preserves relations (absent = unchanged).
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({"language": "it"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["tags"], serde_json::json!(["safari", "zebra"]));
    assert_eq!(v["identifiers"]["isbn"], "978-0000000001");
    // Empty list/map clears relations.
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({"authors": [], "tags": [], "identifiers": {}}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(v["authors"].is_null(), "cleared authors: {v}");
    assert_eq!(v["tags"], serde_json::json!([]));
    assert_eq!(v["identifiers"], serde_json::json!({}));
    // Locked relations reject 422 (Calibre aliases mirror the importer).
    sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
        .bind(r#"["authors"]"#)
        .bind(fx.alice_second_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    let body = serde_json::json!({"authors": ["New Author"]}).to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{}", fx.alice_second_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "locked_field");
    // `isbn` lock covers an identifiers edit carrying that scheme.
    sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
        .bind(r#"["isbn"]"#)
        .bind(fx.alice_second_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    let body = serde_json::json!({"identifiers": {"isbn": "978-2"}}).to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{}", fx.alice_second_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "locked_field");
    // Invalid patches are 400: empty title, empty patch, unknown field,
    // wrong-typed relation, empty relation entry.
    for body in [
        serde_json::json!({"title": "  "}).to_string(),
        serde_json::json!({}).to_string(),
        serde_json::json!({"bogus_field": "X"}).to_string(),
        serde_json::json!({"authors": "X"}).to_string(),
        serde_json::json!({"authors": ["  "]}).to_string(),
        serde_json::json!({"tags": ["ok", ""]}).to_string(),
        serde_json::json!({"identifiers": {"isbn": "  "}}).to_string(),
        serde_json::json!({"identifiers": {"": "x"}}).to_string(),
    ] {
        let (s, _, b) = send(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/books/{}", fx.alice_zebra_uuid),
            Some(&fx.alice_cookie),
            None,
            Some(&body),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "invalid_input");
    }
    // Locked title: 422 locked_field, value unchanged.
    sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
        .bind(r#"["title"]"#)
        .bind(fx.alice_second_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    let body = serde_json::json!({"title": "New Title"}).to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{}", fx.alice_second_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "locked_field");
    assert_eq!(v["status"], 422);
    let v = detail_json(fx.app.clone(), &fx.alice_second_uuid, &fx.alice_cookie).await;
    assert_eq!(v["title"], "Alice Second", "locked title unchanged");
    // An unlocked field on the same book still edits.
    let body = serde_json::json!({"language": "fr"}).to_string();
    let (s, _, _) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{}", fx.alice_second_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    // Invisible book PATCH is the identical 404 as a nonexistent uuid.
    let body = serde_json::json!({"title": "Stolen"}).to_string();
    let (s1, _, b1) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{}", fx.alice_zebra_uuid),
        Some(&fx.bob_cookie),
        None,
        Some(&body),
    )
    .await;
    let (s2, _, b2) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{NONEXISTENT_UUID}"),
        Some(&fx.bob_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s1, StatusCode::NOT_FOUND);
    assert_eq!(s2, StatusCode::NOT_FOUND);
    assert_eq!(b1, b2, "invisible and nonexistent PATCH must be identical");
    // Visible but read-only is 403.
    let body = serde_json::json!({"title": "Bob Edit"}).to_string();
    let (s, _, b) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{}", fx.bob_zebra_uuid),
        Some(&fx.bob_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "forbidden");
    // Bearer tokens: read-only scope is the identical 401, read+write works.
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    let (_r, read_token) = seed_token(&fx.db, alice.id, r#"["read"]"#, None).await;
    let (_r, rw_token) = seed_token(&fx.db, alice.id, r#"["read","write"]"#, None).await;
    let (s, v) = patch_book_bearer(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &read_token,
        serde_json::json!({"language": "it"}),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(v["title"], "unauthenticated");
    let (s, v) = patch_book_bearer(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &rw_token,
        serde_json::json!({"language": "it"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["language"], "it");
}
