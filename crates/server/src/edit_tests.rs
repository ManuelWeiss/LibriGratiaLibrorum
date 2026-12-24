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
    assert_eq!(
        v["authors"],
        serde_json::json!([
            {"name": "Alice Author", "sort": "Author Alice"},
            {"name": "Zed Author", "sort": "Author Zed"},
        ])
    );
    assert_eq!(v["tags"], serde_json::json!(["safari", "zebra"]));
    assert_eq!(v["identifiers"]["isbn"], "978-0000000001");
    assert_eq!(v["identifiers"]["lccn"], "abc-1");
    assert_eq!(v["identifiers"].as_object().unwrap().len(), 2);
    let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
    assert_eq!(
        v["authors"],
        serde_json::json!([
            {"name": "Alice Author", "sort": "Author Alice"},
            {"name": "Zed Author", "sort": "Author Zed"},
        ])
    );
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
    assert_eq!(v["authors"], serde_json::json!([]), "cleared authors: {v}");
    assert_eq!(v["tags"], serde_json::json!([]));
    assert_eq!(v["identifiers"], serde_json::json!({}));
    // Locked relations reject 422 (Calibre aliases mirror the importer).
    sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
        .bind(r#"["authors"]"#)
        .bind(fx.alice_second_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_second_uuid,
        &fx.alice_cookie,
        serde_json::json!({"authors": ["New Author"]}),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["title"], "locked_field");
    // `isbn` lock covers an identifiers edit carrying that scheme.
    sqlx::query("UPDATE books SET metadata_locked_json = ? WHERE id = ?")
        .bind(r#"["isbn"]"#)
        .bind(fx.alice_second_id)
        .execute(fx.db.pool())
        .await
        .unwrap();
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_second_uuid,
        &fx.alice_cookie,
        serde_json::json!({"identifiers": {"isbn": "978-2"}}),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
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
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_second_uuid,
        &fx.alice_cookie,
        serde_json::json!({"title": "New Title"}),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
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

#[tokio::test]
async fn single_null_clears_scalar() {
    let fx = matrix_fixture().await;
    // Seed values to clear.
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({
            "publisher": "Acme Press",
            "series": "Saga",
            "series_index": 3.0,
            "pubdate": "2024-01-01",
            "description": "Blurb text",
            "source_rating": 8,
            "authors": ["Alice Author"],
            "tags": ["zebra"],
            "identifiers": {"isbn": "978-0000000001"}
        }),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["publisher"], "Acme Press");
    assert_eq!(v["series"], "Saga");
    // Scalar-only null is 200 (not 400) and clears to null on re-read.
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({"publisher": null}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["publisher"].is_null(), "cleared publisher: {v}");
    let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
    assert!(v["publisher"].is_null(), "re-read cleared publisher: {v}");
    // Mixed clear+set: publisher stays cleared, language sets.
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({"publisher": "Acme Press", "language": "de"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["publisher"], "Acme Press");
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({"publisher": null, "language": "it"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["publisher"].is_null(), "mixed cleared publisher: {v}");
    assert_eq!(v["language"], "it");
    let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
    assert!(v["publisher"].is_null());
    assert_eq!(v["language"], "it");
    // Remaining detail-carried scalars clear by null too (one patch
    // each stays 200). `description` is write-only (not in
    // `BookDetailDto`), so it is checked via the DB below.
    for (field, seeded) in [
        ("series", serde_json::json!("Saga")),
        ("series_index", serde_json::json!(3.0)),
        ("pubdate", serde_json::json!("2024-01-01")),
        ("source_rating", serde_json::json!(8)),
    ] {
        let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
        assert_eq!(v[field], seeded, "seeded {field}: {v}");
    }
    for field in ["series", "series_index", "pubdate", "source_rating"] {
        let (s, v) = patch_book(
            fx.app.clone(),
            &fx.alice_zebra_uuid,
            &fx.alice_cookie,
            serde_json::json!({field: null}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{field}: {v}");
        assert!(v[field].is_null(), "cleared {field}: {v}");
        let v = detail_json(fx.app.clone(), &fx.alice_zebra_uuid, &fx.alice_cookie).await;
        assert!(v[field].is_null(), "re-read cleared {field}: {v}");
    }
    // Description null clears too (200, verified in the DB since the
    // detail DTO does not carry it).
    let stored: Option<String> = sqlx::query_scalar("SELECT description FROM books WHERE uuid = ?")
        .bind(&fx.alice_zebra_uuid)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(stored.as_deref(), Some("Blurb text"));
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({"description": null}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let stored: Option<String> = sqlx::query_scalar("SELECT description FROM books WHERE uuid = ?")
        .bind(&fx.alice_zebra_uuid)
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    assert_eq!(stored, None, "description cleared");
    // Relation null clears and empty list still clears.
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({"tags": null, "authors": null, "identifiers": null}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["authors"], serde_json::json!([]));
    assert_eq!(v["tags"], serde_json::json!([]));
    assert_eq!(v["identifiers"], serde_json::json!({}));
    // Re-set then clear via empty list/map (still a clear path).
    let (s, _) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({"tags": ["again"], "identifiers": {"isbn": "978-9"}}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({"tags": [], "identifiers": {}}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["tags"], serde_json::json!([]));
    assert_eq!(v["identifiers"], serde_json::json!({}));
    // `{}` is still 400 (no key present).
    let (s, v) = patch_book(
        fx.app.clone(),
        &fx.alice_zebra_uuid,
        &fx.alice_cookie,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["title"], "invalid_input");
}
