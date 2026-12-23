//! Scan-trigger contract tests (inline + enqueue).
//!
//! `CONTRACT_MAP` already carries the one entry for
//! `post /api/v1/collections/{name}/scan` (the map is keyed by
//! method+path, and the coverage test requires exactly one entry
//! per spec operation — a second entry for `mode=enqueue` on the
//! same path would break that equality). Both tests below exercise
//! that single operation; this file's `scan_contract` (inline) and
//! `scan_enqueue_contract` (enqueue) together cover it.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;
use crate::test_support::{cookie_from, login_ok};

#[tokio::test]
async fn scan_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Alice has write on alice-priv: happy path 200 ScanResponse.
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/alice-priv/scan",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(
        &spec,
        "post",
        "/api/v1/collections/{name}/scan",
        status,
        &body,
    );
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    for field in [
        "added",
        "updated",
        "moved",
        "restored",
        "missing",
        "generation",
        "outcome",
    ] {
        assert!(v.get(field).is_some(), "scan response carries {field}: {v}");
    }
    assert!(v["generation"].as_i64().unwrap() >= 1);
    assert!(v["outcome"].as_str().is_some());
    // Bob has only read on bob-priv... alice cannot see it at all:
    // invisible is the identical 404 as a nonexistent collection.
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/bob-priv/scan",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let invisible = assert_problem(&spec, &h, &b, s);
    assert_eq!(invisible["title"], "not_found");
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/no-such-collection/scan",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let nonexistent = assert_problem(&spec, &h, &b, s);
    assert_eq!(nonexistent, invisible);
    // Bob sees bob-priv but only with read: 422 generic, no oracle.
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/bob-priv/scan",
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    // Unauthenticated is 401.
    let (s, h, b) = send(
        fx.app,
        "POST",
        "/api/v1/collections/alice-priv/scan",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
}

#[tokio::test]
async fn scan_enqueue_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    const PATH: &str = "/api/v1/collections/{name}/scan";
    // Alice has write on alice-priv: enqueue answers 202 {id, state}.
    // No worker runs in-process (it is spawned only from `main`), so
    // the job stays `queued` for the assertions below.
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/alice-priv/scan?mode=enqueue",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_valid_response_body(&spec, "post", PATH, status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(v.get("id").is_some(), "enqueue carries id: {v}");
    assert!(v.get("state").is_some(), "enqueue carries state: {v}");
    assert_eq!(v["state"], "queued");
    let job_id = v["id"].as_i64().unwrap();
    let row = fx.db.get_job(job_id).await.unwrap();
    assert_eq!(row.kind, "scan_collection");
    assert_eq!(row.idempotency_key, "scan_collection:alice-priv");
    assert_eq!(
        row.payload_json,
        r#"{"collection":"alice-priv","deep":false}"#
    );
    assert_eq!(row.max_attempts, 3);
    // Idempotent double-enqueue: same id, still 202, no duplicate row.
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/alice-priv/scan?mode=enqueue",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "re-enqueue is also 202");
    let v2: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v2["id"], job_id, "re-enqueue returns the SAME job");
    assert_eq!(v2["state"], "queued");
    assert_eq!(
        fx.db.list_jobs(Some("queued"), 10).await.unwrap().len(),
        1,
        "no duplicate job was created"
    );
    // Explicit mode=inline is the byte-identical legacy path.
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/alice-priv/scan?mode=inline",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "post", PATH, status, &body);
    // Same auth matrix as inline: invisible is the identical 404 as
    // a nonexistent collection.
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/bob-priv/scan?mode=enqueue",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let invisible = assert_problem(&spec, &h, &b, s);
    assert_eq!(invisible["title"], "not_found");
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/no-such-collection/scan?mode=enqueue",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let nonexistent = assert_problem(&spec, &h, &b, s);
    assert_eq!(nonexistent, invisible);
    // Read-only is 422, unauthenticated is 401 (same matrix).
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/bob-priv/scan?mode=enqueue",
        Some(&fx.bob_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_editable");
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/alice-priv/scan?mode=enqueue",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
    // Unknown mode is 400 invalid_input for an authorized caller,
    // but 401 still wins for an unauthenticated one (mode is
    // validated after the auth matrix in the handler).
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/alice-priv/scan?mode=bogus",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "invalid_input");
    let (s, h, b) = send(
        fx.app,
        "POST",
        "/api/v1/collections/alice-priv/scan?mode=bogus",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
}

#[tokio::test]
async fn admin_scans_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (admin_headers, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&admin_headers);
    const LIST: &str = "/api/v1/admin/scans";
    const RELEASE: &str = "/api/v1/admin/collections/{name}/scan-lock/release";

    // 401 logged-out, 403 non-admin (before any lookup) on both routes.
    for (method, uri, declared) in [
        ("GET", "/api/v1/admin/scans", LIST),
        (
            "POST",
            "/api/v1/admin/collections/alice-priv/scan-lock/release",
            RELEASE,
        ),
        (
            "POST",
            "/api/v1/admin/collections/ghost/scan-lock/release",
            RELEASE,
        ),
    ] {
        let (s, h, b) = send(fx.app.clone(), method, uri, None, None, None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {uri}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "unauthenticated");
        assert_declared_status(&spec, &method.to_lowercase(), declared, s);
        let (s, h, b) = send(
            fx.app.clone(),
            method,
            uri,
            Some(&fx.alice_cookie),
            None,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {uri}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "forbidden");
        assert_declared_status(&spec, &method.to_lowercase(), declared, s);
    }

    // List: every collection, idle (no scanner_state rows yet).
    let (status, _, body) = get_with_cookie(fx.app.clone(), LIST, Some(&admin_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", LIST, status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row["generation"], 0);
        assert_eq!(row["locked_until"], serde_json::Value::Null);
        assert_eq!(row["lock_held"], false);
        assert_eq!(row["last_outcome"], serde_json::Value::Null);
        assert_eq!(row["updated_at"], serde_json::Value::Null);
    }

    // Seed a held lock on alice-priv directly in storage.
    let alice_coll = fx.db.get_collection_by_name("alice-priv").await.unwrap();
    fx.db.claim_scan(alice_coll.id).await.unwrap();
    let (status, _, body) = get_with_cookie(fx.app.clone(), LIST, Some(&admin_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", LIST, status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let alice_row = v
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["collection"] == "alice-priv")
        .unwrap()
        .clone();
    assert_eq!(alice_row["lock_held"], true);
    assert!(alice_row["locked_until"].as_str().is_some());
    assert!(alice_row["generation"].as_i64().unwrap() >= 1);

    // Inline scan while held is 409 conflict (not 500) with the
    // scanner message (locked until + --force) as detail.
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/alice-priv/scan",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "conflict");
    assert_declared_status(&spec, "post", "/api/v1/collections/{name}/scan", s);
    let detail = v["detail"].as_str().unwrap_or("");
    assert!(detail.contains("locked until"), "detail: {detail}");
    assert!(detail.contains("--force"), "detail: {detail}");

    // Release: true, then idempotent false. Unknown collection for an
    // admin is 404 (non-admin already got 403 above, even for ghost).
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/admin/collections/alice-priv/scan-lock/release",
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "post", RELEASE, status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["collection"], "alice-priv");
    assert_eq!(v["released"], true);
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/admin/collections/alice-priv/scan-lock/release",
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "post", RELEASE, status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["released"], false);
    // Re-list shows idle with released-by-admin outcome.
    let (status, _, body) = get_with_cookie(fx.app.clone(), LIST, Some(&admin_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let alice_row = v
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["collection"] == "alice-priv")
        .unwrap()
        .clone();
    assert_eq!(alice_row["lock_held"], false);
    assert_eq!(alice_row["last_outcome"], "released-by-admin");
    // Unknown collection (admin) is 404.
    let (s, h, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/admin/collections/ghost/scan-lock/release",
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_found");
    assert_declared_status(&spec, "post", RELEASE, s);
}
