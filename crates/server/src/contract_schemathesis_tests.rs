//! Schemathesis replay corpus (schemathesis-1).
//!
//! Deterministic replays of every malformed input the live
//! Schemathesis run flagged as `ST202 Schema-valid request
//! rejected` (seed 42). Each case pins the plan-intended
//! rejection: 400 `invalid_input` for boundary values the
//! OpenAPI schema under-specifies (empty strings/arrays,
//! empty patch, out-of-range progress, short passwords) and
//! 422 for the business-rule rejections the schema cannot
//! express (invisible ids, unknown provider/mode). None of
//! these is a 500, a 403 where 404 is the contract, or a
//! response-schema drift: the server is right, the check is
//! over-strict. `fuzz/http/schemathesis.toml` documents the
//! same allowances per operation.
//!
//! The live harness (`fuzz/http/`) replays these inputs via
//! `st replay` (NDJSON/HAR in `fuzz/http/replays/`); this
//! file is the in-process twin, preferred over a cassette
//! because it runs under `cargo test` offline.

use axum::http::StatusCode;

use crate::contract_fixtures::{create_shelf, fixture};
use crate::contract_spec::assert_problem;
use crate::test_support::*;

#[tokio::test]
async fn schemathesis_replay_provider_empty_is_422() {
    let fx = fixture().await;
    let uri = format!(
        "/api/v1/books/{}/provider-candidates?provider=",
        fx.alice_book_uuid
    );
    let (s, _h, b) = get_with_cookie(fx.app.clone(), &uri, Some(&fx.alice_cookie)).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "unknown_provider");
}

#[tokio::test]
async fn schemathesis_replay_search_missing_q_is_400() {
    let fx = fixture().await;
    for uri in ["/api/v1/search", "/api/v1/search?q="] {
        let (s, _h, b) = get_with_cookie(fx.app.clone(), uri, Some(&fx.alice_cookie)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}: {b:?}");
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["title"], "invalid_input", "{uri}");
    }
}

#[tokio::test]
async fn schemathesis_replay_empty_patch_is_400() {
    let fx = fixture().await;
    let uri = format!("/api/v1/books/{}", fx.alice_book_uuid);
    let (s, _h, b) = send(
        fx.app.clone(),
        "PATCH",
        &uri,
        Some(&fx.alice_cookie),
        None,
        Some("{}"),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn schemathesis_replay_bulk_edit_empty_is_400() {
    let fx = fixture().await;
    let (s, _h, b) = post_json(
        fx.app.clone(),
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        r#"{"patch": {}, "uuids": []}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn schemathesis_replay_bulk_edit_fake_uuids_is_422() {
    let fx = fixture().await;
    let (s, _h, b) = post_json(
        fx.app.clone(),
        "/api/v1/books/bulk-edit",
        Some(&fx.alice_cookie),
        r#"{"patch": {"series_index": null}, "uuids": ["not-a-uuid"]}"#,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "not_editable");
}

#[tokio::test]
async fn schemathesis_replay_merge_empty_is_400() {
    let fx = fixture().await;
    let (s, _h, b) = post_json(
        fx.app.clone(),
        "/api/v1/books/merge",
        Some(&fx.alice_cookie),
        r#"{"book_uuids": []}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn schemathesis_replay_merge_fake_uuids_is_422() {
    let fx = fixture().await;
    let (s, _h, b) = post_json(
        fx.app.clone(),
        "/api/v1/books/merge",
        Some(&fx.alice_cookie),
        r#"{"book_uuids": ["00000000-0000-7000-8000-000000000001", "00000000-0000-7000-8000-000000000002"]}"#,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "not_editable");
}

#[tokio::test]
async fn schemathesis_replay_move_empty_is_400() {
    let fx = fixture().await;
    let (s, _h, b) = post_json(
        fx.app.clone(),
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        r#"{"book_uuids": [], "dest_collection": "", "mode": "readonly"}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn schemathesis_replay_split_empty_is_400() {
    let fx = fixture().await;
    let uri = format!("/api/v1/books/{}/split", fx.alice_book_uuid);
    let (s, _h, b) = post_json(
        fx.app.clone(),
        &uri,
        Some(&fx.alice_cookie),
        r#"{"file_ids": []}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn schemathesis_replay_split_fake_ids_is_422() {
    let fx = fixture().await;
    let (s, _h, b) = post_json(
        fx.app.clone(),
        "/api/v1/books/0/split",
        Some(&fx.alice_cookie),
        r#"{"file_ids": [1, 2]}"#,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "not_editable");
}

#[tokio::test]
async fn schemathesis_replay_create_collection_empty_is_400() {
    let fx = fixture().await;
    let (s, _h, b) = post_json(
        fx.app.clone(),
        "/api/v1/collections",
        Some(&fx.alice_cookie),
        r#"{"mode": "", "name": "", "path": ""}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn schemathesis_replay_scan_invalid_mode_is_400() {
    let fx = fixture().await;
    let (s, _h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/alice-priv/scan?mode=readonly",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn schemathesis_replay_scan_readonly_no_mode_is_422() {
    // Bob (read-only) scanning with no mode is the
    // business-rule 422 (owner of the bob-bearer ST202).
    let fx = fixture().await;
    let (s, _h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/bob-priv/scan",
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "not_editable");
}

#[tokio::test]
async fn schemathesis_replay_shelf_empty_name_is_400() {
    let fx = fixture().await;
    let (s, _h, b) = post_json(
        fx.app.clone(),
        "/api/v1/shelves",
        Some(&fx.alice_cookie),
        r#"{"name": ""}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn schemathesis_replay_shelf_add_empty_book_uuid_is_400() {
    let fx = fixture().await;
    let shelf = create_shelf(fx.app.clone(), &fx.alice_cookie, "Replay Shelf").await;
    let uri = format!("/api/v1/shelves/{shelf}/books");
    let (s, _h, b) = post_json(
        fx.app.clone(),
        &uri,
        Some(&fx.alice_cookie),
        r#"{"book_uuid": ""}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn schemathesis_replay_shelf_batch_empty_is_400() {
    let fx = fixture().await;
    let shelf = create_shelf(fx.app.clone(), &fx.alice_cookie, "Replay Batch").await;
    let uri = format!("/api/v1/shelves/{shelf}/books/batch");
    let (s, _h, b) = post_json(
        fx.app.clone(),
        &uri,
        Some(&fx.alice_cookie),
        r#"{"book_uuids": []}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn schemathesis_replay_progress_file_id_zero_is_400() {
    let fx = fixture().await;
    let uri = format!("/api/v1/books/{}/progress", fx.alice_book_uuid);
    let (s, _h, b) = send(
        fx.app.clone(),
        "PUT",
        &uri,
        Some(&fx.alice_cookie),
        None,
        Some(r#"{"cfi": null, "file_id": 0}"#),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b:?}");
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "invalid_input");
}

#[tokio::test]
async fn schemathesis_replay_admin_short_password_is_400() {
    use crate::contract_spec::served_spec;
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Admin cookie via a fresh admin login (fixture admin is
    // `admin` / `admin-password-123`).
    let (ah, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&ah);
    // Short password (<12) on create is rejected before hashing.
    let (s, h, b) = post_json(
        fx.app.clone(),
        "/api/v1/admin/users",
        Some(&admin_cookie),
        r#"{"username": "newbie", "password": "short"}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b:?}");
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
    // Short password on reset is the same 400 (unknown username
    // would be 404, so use a real one).
    let (s, h, b) = post_json(
        fx.app.clone(),
        "/api/v1/admin/users/alice/password",
        Some(&admin_cookie),
        r#"{"password": "short"}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b:?}");
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
}
