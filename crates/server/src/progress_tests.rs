//! Progress-sync handler tests (Phase 4 §12 item 2).
//!
//! Two-user fixture (alice writes, bob reads — see
//! `contract_fixtures::fixture`): alice's book is invisible to bob,
//! so cross-user progress isolation is proven on a shared book in
//! the isolation test (both can read it, each sees only their own
//! row).

#![allow(clippy::too_many_arguments)]

use axum::Router;
use axum::http::StatusCode;

use crate::contract_fixtures::*;
use crate::test_extra::*;
use crate::test_support::*;

async fn put_progress(
    app: Router,
    uuid: &str,
    cookie: Option<&str>,
    body: &str,
) -> (StatusCode, Vec<u8>) {
    let (s, _, b) = send(
        app,
        "PUT",
        &format!("/api/v1/books/{uuid}/progress"),
        cookie,
        None,
        Some(body),
    )
    .await;
    (s, b)
}

async fn get_progress(
    app: Router,
    uuid: &str,
    cookie: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let (s, _, b) = get_with_cookie(app, &format!("/api/v1/books/{uuid}/progress"), cookie).await;
    (
        s,
        serde_json::from_slice(&b).unwrap_or(serde_json::Value::Null),
    )
}

#[tokio::test]
async fn empty_get_is_200_and_put_get_roundtrip() {
    let fx = fixture().await;
    // Never-read book: 200 with every optional field null.
    let (s, v) = get_progress(fx.app.clone(), &fx.alice_book_uuid, Some(&fx.alice_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["book_uuid"], fx.alice_book_uuid);
    assert_eq!(v["percent"], serde_json::Value::Null);
    assert_eq!(v["cfi"], serde_json::Value::Null);
    assert_eq!(v["rating"], serde_json::Value::Null);
    assert_eq!(v["updated_at"], serde_json::Value::Null);
    // PUT a full position, then GET it back.
    let body = serde_json::json!({
        "file_id": fx.alice_file_id,
        "cfi": "epubcfi(/6/4!/4/2:0)",
        "percent": 42.5,
        "page": 7,
        "position_hex": "0001",
        "rating": 8,
    })
    .to_string();
    let (s, b) = put_progress(
        fx.app.clone(),
        &fx.alice_book_uuid,
        Some(&fx.alice_cookie),
        &body,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["percent"], 42.5);
    assert_eq!(v["cfi"], "epubcfi(/6/4!/4/2:0)");
    assert_eq!(v["page"], 7);
    assert_eq!(v["position_hex"], "0001");
    assert_eq!(v["rating"], 8);
    assert_eq!(v["file_id"], fx.alice_file_id);
    assert!(v["updated_at"].as_str().is_some_and(|s| !s.is_empty()));
    let (s, v) = get_progress(fx.app.clone(), &fx.alice_book_uuid, Some(&fx.alice_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["percent"], 42.5);
    assert_eq!(v["cfi"], "epubcfi(/6/4!/4/2:0)");
    // Idempotent: the same PUT again stores the same position.
    let (s, b) = put_progress(
        fx.app.clone(),
        &fx.alice_book_uuid,
        Some(&fx.alice_cookie),
        &body,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["percent"], 42.5);
    assert_eq!(v["rating"], 8);
}

#[tokio::test]
async fn partial_merge_preserves_and_clears() {
    let fx = fixture().await;
    let (s, _) = put_progress(
        fx.app.clone(),
        &fx.alice_book_uuid,
        Some(&fx.alice_cookie),
        r#"{"cfi":"epubcfi(/6/4!/4/2:0)","percent":10.0,"rating":5}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    // A percent-only report must not erase cfi/rating (device sync).
    let (s, b) = put_progress(
        fx.app.clone(),
        &fx.alice_book_uuid,
        Some(&fx.alice_cookie),
        r#"{"percent":20.0}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["percent"], 20.0);
    assert_eq!(v["cfi"], "epubcfi(/6/4!/4/2:0)");
    assert_eq!(v["rating"], 5);
    // A rating-only report must not erase progress.
    let (s, b) = put_progress(
        fx.app.clone(),
        &fx.alice_book_uuid,
        Some(&fx.alice_cookie),
        r#"{"rating":9}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["percent"], 20.0);
    assert_eq!(v["rating"], 9);
    // Explicit null clears one field and keeps the rest.
    let (s, b) = put_progress(
        fx.app.clone(),
        &fx.alice_book_uuid,
        Some(&fx.alice_cookie),
        r#"{"cfi":null,"rating":null}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["cfi"], serde_json::Value::Null);
    assert_eq!(v["rating"], serde_json::Value::Null);
    assert_eq!(v["percent"], 20.0);
    // Empty PUT is a no-op returning the current state.
    let (s, b) = put_progress(
        fx.app.clone(),
        &fx.alice_book_uuid,
        Some(&fx.alice_cookie),
        "{}",
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["percent"], 20.0);
}

#[tokio::test]
async fn out_of_range_is_400_and_foreign_file_is_400() {
    let fx = fixture().await;
    for body in [
        r#"{"percent":101}"#,
        r#"{"percent":-1}"#,
        r#"{"percent":100.1}"#,
        r#"{"rating":11}"#,
        r#"{"rating":-1}"#,
        r#"{"page":0}"#,
        r#"{"cfi":""}"#,
        r#"{"file_id":999999}"#,
        // Bob's file id on alice's book: belongs to another book.
        &format!(r#"{{"file_id":{}}}"#, fx.bob_file_id),
        r#"{"file_uuid":"00000000-0000-7000-8000-000000000000"}"#,
    ] {
        let (s, b) = put_progress(
            fx.app.clone(),
            &fx.alice_book_uuid,
            Some(&fx.alice_cookie),
            body,
        )
        .await;
        assert_eq!(
            s,
            StatusCode::BAD_REQUEST,
            "{body}: {}",
            String::from_utf8_lossy(&b)
        );
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "invalid_input", "{body}");
    }
    // Boundary values pass: 0 and 100, rating 0 and 10.
    for body in [
        r#"{"percent":0,"rating":0,"page":1}"#,
        r#"{"percent":100,"rating":10}"#,
    ] {
        let (s, b) = put_progress(
            fx.app.clone(),
            &fx.alice_book_uuid,
            Some(&fx.alice_cookie),
            body,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{body}: {}", String::from_utf8_lossy(&b));
    }
    // Nothing above created a readable position before the
    // boundary writes: unknown fields are 400 too.
    let (s, _) = put_progress(
        fx.app.clone(),
        &fx.alice_book_uuid,
        Some(&fx.alice_cookie),
        r#"{"bogus":1}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn invisible_is_identical_404_and_unauth_is_401() {
    let fx = fixture().await;
    // Bob cannot see alice's book: PUT and GET are the identical 404.
    let (s, foreign) = put_progress(
        fx.app.clone(),
        &fx.alice_book_uuid,
        Some(&fx.bob_cookie),
        r#"{"percent":50}"#,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, b) = get_progress(fx.app.clone(), &fx.alice_book_uuid, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Nonexistent is byte-identical to foreign.
    let (s, nonexistent) = put_progress(
        fx.app.clone(),
        NONEXISTENT_UUID,
        Some(&fx.bob_cookie),
        r#"{"percent":50}"#,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(
        foreign, nonexistent,
        "invisible vs nonexistent byte-identical"
    );
    // bob sees his own book: sanity 200, so the 404 above is policy.
    let (s, _) = put_progress(
        fx.app.clone(),
        &fx.bob_book_uuid,
        Some(&fx.bob_cookie),
        r#"{"percent":50}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let _ = b;
    // Unauthenticated is 401 on both verbs.
    let (s, _) = get_progress(fx.app.clone(), &fx.alice_book_uuid, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = put_progress(
        fx.app.clone(),
        &fx.alice_book_uuid,
        None,
        r#"{"percent":1}"#,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn cross_user_isolation_and_bearer_scopes() {
    let fx = fixture().await;
    // Bob's book is visible to bob (write) — alice writes there via
    // her admin rights? No: alice cannot see bob's book. Instead
    // share bob's collection with alice for this test: grant read so
    // both see bob's book without sharing the same row.
    // Simpler: both read bob's book only where accessible. Use
    // alice's book + grant bob read so both see it.
    let (s, _) = put_progress(
        fx.app.clone(),
        &fx.alice_book_uuid,
        Some(&fx.alice_cookie),
        r#"{"percent":77.0,"rating":7}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, v) = get_progress(fx.app.clone(), &fx.alice_book_uuid, Some(&fx.alice_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["percent"], 77.0);
    // Bob cannot see alice's book at all (404), so his progress for
    // it is empty by construction; the row is alice-only below.
    let (s, _) = get_progress(fx.app.clone(), &fx.alice_book_uuid, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Shared-book isolation: grant bob read on alice's collection so
    // bob sees the same book — he must see an empty position, and
    // writing his own must not disturb alice's.
    // Grant via storage (test-only shortcut: the sharing HTTP API is
    // admin-owned; the row proves the user-keyed read).
    let coll_id: i64 = sqlx::query_scalar("SELECT id FROM collections WHERE name = 'alice-priv'")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let bob_id: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'bob'")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    fx.db
        .grant_access(coll_id, bob_id, "read", Some("test"))
        .await
        .unwrap();
    let (s, v) = get_progress(fx.app.clone(), &fx.alice_book_uuid, Some(&fx.bob_cookie)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        v["percent"],
        serde_json::Value::Null,
        "bob sees his own empty position"
    );
    let (s, _) = put_progress(
        fx.app.clone(),
        &fx.alice_book_uuid,
        Some(&fx.bob_cookie),
        r#"{"percent":10.0}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "bob may write his own row");
    let (_, v) = get_progress(fx.app.clone(), &fx.alice_book_uuid, Some(&fx.bob_cookie)).await;
    assert_eq!(v["percent"], 10.0);
    let (_, v) = get_progress(fx.app.clone(), &fx.alice_book_uuid, Some(&fx.alice_cookie)).await;
    assert_eq!(v["percent"], 77.0, "alice's row is untouched");
    assert_eq!(v["rating"], 7);
    // Bearer scopes: read bearer GETs but cannot PUT (identical 401);
    // write bearer PUTs.
    let (read_row, read_token) = seed_token(&fx.db, bob_id, r#"["read"]"#, None).await;
    let _ = read_row;
    let (s, _, _) = send(
        fx.app.clone(),
        "GET",
        &format!("/api/v1/books/{}/progress", fx.alice_book_uuid),
        None,
        Some(&read_token),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "read bearer may GET progress");
    let (s, _, _) = send(
        fx.app.clone(),
        "PUT",
        &format!("/api/v1/books/{}/progress", fx.alice_book_uuid),
        None,
        Some(&read_token),
        Some(r#"{"percent":1}"#),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::UNAUTHORIZED,
        "read bearer may not PUT progress"
    );
    // Write-capable bearer carries both scopes (a write-only token
    // is out of scope on every route — see `bearer_tests`).
    let (_write_row, write_token) = seed_token(&fx.db, bob_id, r#"["read","write"]"#, None).await;
    let (s, _, _) = send(
        fx.app.clone(),
        "PUT",
        &format!("/api/v1/books/{}/progress", fx.alice_book_uuid),
        None,
        Some(&write_token),
        Some(r#"{"percent":33.0}"#),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "write bearer may PUT progress");
}

#[tokio::test]
async fn book_detail_and_list_carry_display_fields() {
    let fx = fixture().await;
    let (s, _) = put_progress(
        fx.app.clone(),
        &fx.alice_book_uuid,
        Some(&fx.alice_cookie),
        r#"{"percent":55.0,"rating":6}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let detail = detail_json(fx.app.clone(), &fx.alice_book_uuid, &fx.alice_cookie).await;
    assert_eq!(detail["user_rating"], 6);
    assert_eq!(detail["progress_percent"], 55.0);
    assert!(detail["progress_updated_at"].as_str().is_some());
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/books?limit=100&offset=0",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let item = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["uuid"] == fx.alice_book_uuid)
        .cloned()
        .expect("alice book in list");
    assert_eq!(item["user_rating"], 6);
    assert_eq!(item["progress_percent"], 55.0);
}
