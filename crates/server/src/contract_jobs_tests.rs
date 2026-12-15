//! Job-visibility + cancel contract tests (initiator-scoped: admin
//! sees all, non-admin only their own).

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;
use crate::test_support::{cookie_from, login_ok};

const LIST: &str = "/api/v1/admin/jobs";
const DETAIL: &str = "/api/v1/admin/jobs/{id}";
const CANCEL: &str = "/api/v1/admin/jobs/{id}/cancel";

#[tokio::test]
async fn admin_jobs_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (admin_headers, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&admin_headers);

    // Ground truth from storage: two scan jobs (payload shaped exactly
    // like the CLI `scan_enqueue` payload, one per initiator) + one
    // NULL-initiator reindex job ("{}").
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    let bob = fx.db.get_user_by_name("bob").await.unwrap();
    let scan_first =
        |collection: &str| serde_json::json!({"collection": collection, "deep": false}).to_string();
    let job1 = fx
        .db
        .enqueue_job(
            "scan_collection",
            "scan_collection:alice-priv",
            &scan_first("alice-priv"),
            0,
            3,
            0,
            Some(alice.id),
        )
        .await
        .unwrap();
    let job2 = fx
        .db
        .enqueue_job(
            "scan_collection",
            "scan_collection:bob-priv",
            &scan_first("bob-priv"),
            0,
            3,
            0,
            Some(bob.id),
        )
        .await
        .unwrap();
    let job3 = fx
        .db
        .enqueue_job("reindex", "reindex:main", "{}", 0, 3, 0, None)
        .await
        .unwrap();
    assert_eq!(job1.state, "queued");
    assert_eq!(job1.initiator_user_id, Some(alice.id));
    assert_eq!(job2.initiator_user_id, Some(bob.id));
    assert_eq!(job3.initiator_user_id, None);

    // Logged-out is the identical 401 on every route.
    for (method, uri, declared) in [
        ("GET", LIST.to_string(), LIST),
        ("GET", format!("/api/v1/admin/jobs/{}", job1.id), DETAIL),
        (
            "POST",
            format!("/api/v1/admin/jobs/{}/cancel", job1.id),
            CANCEL,
        ),
    ] {
        let (s, h, b) = send(fx.app.clone(), method, &uri, None, None, None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {uri}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "unauthenticated");
        assert_declared_status(&spec, &method.to_lowercase(), declared, s);
    }

    // Non-admins see only their own jobs: alice's list is exactly
    // her job, bob's is exactly his (the NULL-initiator job is
    // invisible to both).
    for (cookie, expected) in [(&fx.alice_cookie, job1.id), (&fx.bob_cookie, job2.id)] {
        let (status, _, body) = get_with_cookie(fx.app.clone(), LIST, Some(cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert_valid_response_body(&spec, "get", LIST, status, &body);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let items = v.as_array().unwrap();
        assert_eq!(items.len(), 1, "scoped list: {v}");
        assert_eq!(items[0]["id"], expected);
    }

    // A foreign or NULL-initiator job for a non-admin is the
    // identical 404 as a nonexistent id (byte-identical body).
    let (nx_s, _nx_h, nx_b) = send(
        fx.app.clone(),
        "GET",
        "/api/v1/admin/jobs/999999",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(nx_s, StatusCode::NOT_FOUND);
    for (method, uri, declared) in [
        ("GET", format!("/api/v1/admin/jobs/{}", job2.id), DETAIL),
        ("GET", format!("/api/v1/admin/jobs/{}", job3.id), DETAIL),
        (
            "POST",
            format!("/api/v1/admin/jobs/{}/cancel", job2.id),
            CANCEL,
        ),
        (
            "POST",
            format!("/api/v1/admin/jobs/{}/cancel", job3.id),
            CANCEL,
        ),
    ] {
        let (s, h, b) = send(
            fx.app.clone(),
            method,
            &uri,
            Some(&fx.alice_cookie),
            None,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{method} {uri}");
        assert_eq!(
            b, nx_b,
            "{method} {uri} must be byte-identical to nonexistent"
        );
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "not_found", "{method} {uri}");
        assert_declared_status(&spec, &method.to_lowercase(), declared, s);
    }
    // The foreign cancel attempts changed nothing (zero state change).
    assert_eq!(fx.db.get_job(job2.id).await.unwrap().state, "queued");
    assert_eq!(fx.db.get_job(job3.id).await.unwrap().state, "queued");

    // List: 200 array, schema-valid, newest-first, never the raw
    // payload or idempotency key.
    let (status, headers, body) = get_with_cookie(fx.app.clone(), LIST, Some(&admin_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", LIST, status, &body);
    assert_security_headers(&headers);
    let text = String::from_utf8_lossy(&body);
    assert!(
        !text.contains("payload_json"),
        "raw payload must not cross the wire: {text}"
    );
    assert!(
        !text.contains("idempotency_key"),
        "idempotency key must not cross the wire: {text}"
    );
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let items = v.as_array().unwrap();
    assert_eq!(items.len(), 3);
    let ids: Vec<i64> = items.iter().map(|j| j["id"].as_i64().unwrap()).collect();
    assert_eq!(ids, [job3.id, job2.id, job1.id], "newest-first");
    // Newest (reindex, "{}") has no summary; the scan jobs expose only
    // the collection name.
    assert_eq!(items[0]["kind"], "reindex");
    assert_eq!(items[0]["summary"], serde_json::Value::Null);
    assert_eq!(items[1]["kind"], "scan_collection");
    assert_eq!(items[1]["summary"], "bob-priv");
    assert_eq!(items[2]["summary"], "alice-priv");
    // The initiator field is present on every row: NULL for the
    // CLI-style reindex job, the owner id otherwise.
    assert_eq!(items[0]["initiator_user_id"], serde_json::Value::Null);
    assert_eq!(items[1]["initiator_user_id"], bob.id);
    assert_eq!(items[2]["initiator_user_id"], alice.id);
    for item in items {
        assert_eq!(item["state"], "queued");
        assert_eq!(item["attempts"], 0);
        assert_eq!(item["max_attempts"], 3);
        assert_eq!(item["error"], serde_json::Value::Null);
        assert_eq!(item["lease_until"], serde_json::Value::Null);
        assert_eq!(item["worker_claim"], serde_json::Value::Null);
        assert!(!item["run_after"].as_str().unwrap().is_empty());
        assert!(!item["created"].as_str().unwrap().is_empty());
        assert_eq!(item["started_at"], serde_json::Value::Null);
        assert_eq!(item["finished_at"], serde_json::Value::Null);
    }

    // Detail: 200, schema-valid, mirrors the storage row.
    let uri = format!("/api/v1/admin/jobs/{}", job1.id);
    let (status, _, body) = get_with_cookie(fx.app.clone(), &uri, Some(&admin_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", DETAIL, status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["id"], job1.id);
    assert_eq!(v["summary"], "alice-priv");
    assert_eq!(v["initiator_user_id"], alice.id);

    // Unknown and non-numeric ids are the identical 404 on both
    // per-job routes (the download file_id precedent).
    for (method, uri, declared) in [
        ("GET", "/api/v1/admin/jobs/999999".to_string(), DETAIL),
        ("GET", "/api/v1/admin/jobs/abc".to_string(), DETAIL),
        (
            "POST",
            "/api/v1/admin/jobs/999999/cancel".to_string(),
            CANCEL,
        ),
        ("POST", "/api/v1/admin/jobs/abc/cancel".to_string(), CANCEL),
    ] {
        let (s, h, b) = send(
            fx.app.clone(),
            method,
            &uri,
            Some(&admin_cookie),
            None,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{method} {uri}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "not_found");
        assert_declared_status(&spec, &method.to_lowercase(), declared, s);
    }

    // Cancel a queued job: 200 with the job at "cancelled", then a
    // detail re-read asserts the state stuck.
    let uri = format!("/api/v1/admin/jobs/{}/cancel", job1.id);
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        &uri,
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "post", CANCEL, status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["state"], "cancelled");
    assert!(!v["finished_at"].as_str().unwrap().is_empty());
    let uri = format!("/api/v1/admin/jobs/{}", job1.id);
    let (status, _, body) = get_with_cookie(fx.app.clone(), &uri, Some(&admin_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["state"], "cancelled", "cancelled state must stick");

    // Idempotent: cancelling again is still 200 "cancelled"...
    let uri = format!("/api/v1/admin/jobs/{}/cancel", job1.id);
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        &uri,
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "re-cancel is idempotent");
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["state"], "cancelled");

    // ...and cancelling an already-finished job is 200 with its
    // finished state (never an error, never a state change).
    let job4 = fx
        .db
        .enqueue_job("reindex", "reindex:done", "{}", 0, 3, 0, None)
        .await
        .unwrap();
    fx.db.complete_job(job4.id).await.unwrap();
    let uri = format!("/api/v1/admin/jobs/{}/cancel", job4.id);
    let (status, _, body) = send(
        fx.app.clone(),
        "POST",
        &uri,
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "cancel on finished is a no-op 200");
    assert_valid_response_body(&spec, "post", CANCEL, status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["state"], "done");
}

/// Newest-first must hold past the 100-job page window, regardless of
/// priority: seeding >100 jobs with the oldest at the highest priority
/// pins that the listing pages the newest window in SQL (`ORDER BY id
/// DESC`), not a priority-ordered window re-sorted in the handler
/// (which would drop the newest jobs once >100 exist).
#[tokio::test]
async fn admin_jobs_list_is_newest_first_by_id_past_the_limit() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let (admin_headers, _) = login_ok(fx.app.clone(), "admin", "admin-password-123").await;
    let admin_cookie = cookie_from(&admin_headers);

    // 105 jobs, oldest highest-priority: under priority-first paging
    // the newest 5 would never reach the handler's re-sort.
    let mut seeded_ids = Vec::new();
    for i in 0..105i64 {
        let job = fx
            .db
            .enqueue_job(
                "reindex",
                &format!("reindex:overflow-{i}"),
                "{}",
                105 - i,
                3,
                0,
                None,
            )
            .await
            .unwrap();
        seeded_ids.push(job.id);
    }

    let (status, _, body) = get_with_cookie(fx.app.clone(), LIST, Some(&admin_cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_valid_response_body(&spec, "get", LIST, status, &body);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let items = v.as_array().unwrap();
    let ids: Vec<i64> = items.iter().map(|j| j["id"].as_i64().unwrap()).collect();
    let expected: Vec<i64> = seeded_ids.iter().rev().take(100).copied().collect();
    assert_eq!(items.len(), 100, "list is capped at the newest 100");
    assert_eq!(
        ids, expected,
        "newest-first by id: the newest 100 jobs, highest id first"
    );
    assert_eq!(ids.first(), Some(&seeded_ids[104]), "newest job leads");
    assert_eq!(
        ids.last(),
        Some(&seeded_ids[5]),
        "6th-newest job ends the page"
    );
}

/// Initiator cancel + bearer scope matrix + HTTP scan-enqueue
/// stamping + disabled-owner tokens. Uses direct storage enqueue for
/// the move-shaped row (alice's second job) and the HTTP scan path
/// for the scan-shaped row, so both enqueue sites' initiator is
/// pinned over the wire.
#[tokio::test]
async fn jobs_initiator_bearer_and_disabled_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    let alice = fx.db.get_user_by_name("alice").await.unwrap();
    let bob = fx.db.get_user_by_name("bob").await.unwrap();

    // HTTP scan enqueue by alice stamps her as initiator; a direct
    // move-shaped row with bob as initiator stands in for the move
    // site (whose HTTP path is pinned in `transfer_tests`).
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/collections/alice-priv/scan?mode=enqueue",
        Some(&fx.alice_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let scan_job_id = serde_json::from_slice::<serde_json::Value>(&b).unwrap()["id"]
        .as_i64()
        .unwrap();
    let move_job = fx
        .db
        .enqueue_job(
            "move_files",
            "move_files:initiator-test",
            r#"{"mode":"transfer","dest_collection":"alice-priv","book_uuids":[]}"#,
            0,
            3,
            0,
            Some(bob.id),
        )
        .await
        .unwrap();
    assert_eq!(
        fx.db.get_job(scan_job_id).await.unwrap().initiator_user_id,
        Some(alice.id)
    );

    // The initiator can read + cancel their own job over HTTP.
    let (s, _, b) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/admin/jobs/{scan_job_id}"),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_valid_response_body(&spec, "get", DETAIL, s, &b);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["initiator_user_id"], alice.id);
    // ...but not bob's.
    let (s, _, _) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/admin/jobs/{}", move_job.id),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Non-numeric id for a non-admin is the identical 404.
    let (s, h, b) = get_with_cookie(
        fx.app.clone(),
        "/api/v1/admin/jobs/abc",
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "not_found");

    // Bearer read-scope token: list/get scoped to alice, own cancel
    // is 401 (write scope required) with zero state change.
    let (_read_row, read_token) = seed_token(&fx.db, alice.id, r#"["read"]"#, None).await;
    let (s, _, b) = send(fx.app.clone(), "GET", LIST, None, Some(&read_token), None).await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    let items = v.as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], scan_job_id);
    let (s, _, _) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/admin/jobs/{scan_job_id}/cancel"),
        None,
        Some(&read_token),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "read-only token cannot cancel");
    assert_eq!(fx.db.get_job(scan_job_id).await.unwrap().state, "queued");

    // Bearer write-only token is out of scope for reads (401) but a
    // read+write token can cancel the initiator's own job.
    let (_write_row, write_only) = seed_token(&fx.db, alice.id, r#"["write"]"#, None).await;
    let (s, _, _) = send(fx.app.clone(), "GET", LIST, None, Some(&write_only), None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (_rw_row, rw_token) = seed_token(&fx.db, alice.id, r#"["read","write"]"#, None).await;
    let (s, _, b) = send(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/admin/jobs/{scan_job_id}/cancel"),
        None,
        Some(&rw_token),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_valid_response_body(&spec, "post", CANCEL, s, &b);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["state"], "cancelled");
    assert_eq!(fx.db.get_job(scan_job_id).await.unwrap().state, "cancelled");

    // Disabled-owner: bob's read token dies with the account (401
    // on list/get/cancel alike).
    let (_bob_row, bob_token) = seed_token(&fx.db, bob.id, r#"["read","write"]"#, None).await;
    fx.db.disable_user(bob.id, true).await.unwrap();
    for (method, uri) in [
        ("GET", LIST.to_string()),
        ("GET", format!("/api/v1/admin/jobs/{}", move_job.id)),
        ("POST", format!("/api/v1/admin/jobs/{}/cancel", move_job.id)),
    ] {
        let (s, _, _) = send(fx.app.clone(), method, &uri, None, Some(&bob_token), None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
    assert_eq!(fx.db.get_job(move_job.id).await.unwrap().state, "queued");
}
