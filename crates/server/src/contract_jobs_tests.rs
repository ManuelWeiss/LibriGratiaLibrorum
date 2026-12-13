//! Admin job-visibility + cancel contract tests.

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
    // like the CLI `scan_enqueue` payload) + one reindex job ("{}").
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
        )
        .await
        .unwrap();
    let job3 = fx
        .db
        .enqueue_job("reindex", "reindex:main", "{}", 0, 3, 0)
        .await
        .unwrap();
    assert_eq!(job1.state, "queued");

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

    // Authenticated non-admin is 403 forbidden on every route.
    for (method, uri, declared) in [
        ("GET", LIST.to_string(), LIST),
        ("GET", format!("/api/v1/admin/jobs/{}", job1.id), DETAIL),
        (
            "POST",
            format!("/api/v1/admin/jobs/{}/cancel", job1.id),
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
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {uri}");
        let v = assert_problem(&spec, &h, &b, s);
        assert_eq!(v["title"], "forbidden", "{method} {uri}");
        assert_declared_status(&spec, &method.to_lowercase(), declared, s);
    }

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
        .enqueue_job("reindex", "reindex:done", "{}", 0, 3, 0)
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
