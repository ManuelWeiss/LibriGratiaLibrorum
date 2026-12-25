//! Move (reference transfer) contract test.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_http::send_json_problem;
use crate::contract_spec::*;
use crate::test_library::move_fixture;

#[tokio::test]
async fn move_contract() {
    let fx = move_fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Happy path: 202 with {job_id, state}, job queued (the transfer
    // itself runs on the server background worker, executed here by
    // hand like `worker_tests` does).
    let body = serde_json::json!({"book_uuids": [fx.mover_uuid], "dest_collection": "dst", "mode": "transfer"});
    let text = body.to_string();
    let (s, _, resp) = send(
        fx.app.clone(),
        "POST",
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        None,
        Some(&text),
    )
    .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    assert_valid_response_body(&spec, "post", "/api/v1/books/move", s, &resp);
    let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["state"], "queued");
    let job_id = v["job_id"].as_i64().unwrap();
    let job = fx.db.get_job(job_id).await.unwrap();
    assert_eq!(job.kind, "move_files");
    assert_eq!(job.state, "queued");
    // The worker runs it.
    let handler = crate::worker::ServerHandler {
        db: fx.db.clone(),
        data_dir: fx._dir.path().to_path_buf(),
        embedder: None,
        object_store_factory: crate::worker::test_factory(),
    };
    let worker = lgl_jobs::Worker::new(fx.db.clone(), vec!["move_files".to_string()], 60, handler);
    assert_eq!(worker.run_until_idle().await.unwrap(), 1);
    assert_eq!(fx.db.get_job(job_id).await.unwrap().state, "done");
    // The book is served from the destination now (same identity).
    let (s, _, body) = get_with_cookie(
        fx.app.clone(),
        &format!("/api/v1/books/{}", fx.mover_uuid),
        Some(&fx.alice_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["files"].as_array().unwrap().len(), 1);
    assert_eq!(v["files"][0]["id"], fx.mover_file_id);
    // A collection bob has read on but not write on: generic 422
    // (no oracle for which side failed). The book (Dst Twin) is
    // visible to bob, so only the write check can fail.
    send_json_problem(
        &spec,
        fx.app.clone(),
        "POST",
        "/api/v1/books/move",
        Some(&fx.bob_cookie),
        &serde_json::json!({"book_uuids": [fx.dst_twin_uuid], "dest_collection": "dst", "mode": "transfer"}),
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_editable",
    )
    .await;
    // Physical/copy into the readonly destination of this fixture
    // are the generic 422 (managed-placement rules — the fixture's
    // collections are readonly, see `physical_tests` for the
    // managed happy paths); unknown modes are answered with the
    // roadmap (never queued).
    send_json_problem(
        &spec,
        fx.app.clone(),
        "POST",
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        &serde_json::json!({"book_uuids": [fx.joiner_uuid], "dest_collection": "dst", "mode": "physical"}),
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_editable",
    )
    .await;
    send_json_problem(
        &spec,
        fx.app.clone(),
        "POST",
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        &serde_json::json!({"book_uuids": [fx.joiner_uuid], "dest_collection": "dst", "mode": "copy"}),
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_editable",
    )
    .await;
    send_json_problem(
        &spec,
        fx.app.clone(),
        "POST",
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        &serde_json::json!({"book_uuids": [fx.joiner_uuid], "dest_collection": "dst", "mode": "explode"}),
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_yet_supported",
    )
    .await;
    // Invisible books and nonexistent books are the identical 404.
    // The Mover book already lives in `dst` (which bob reads), so it
    // is *visible* to bob here; probe with Joiner (still src-only).
    send_json_problem(
        &spec,
        fx.app.clone(),
        "POST",
        "/api/v1/books/move",
        Some(&fx.bob_cookie),
        &serde_json::json!({"book_uuids": [fx.joiner_uuid], "dest_collection": "dst", "mode": "transfer"}),
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    send_json_problem(
        &spec,
        fx.app.clone(),
        "POST",
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        &serde_json::json!({"book_uuids": ["00000000-0000-7000-8000-0000000000ff"], "dest_collection": "dst", "mode": "transfer"}),
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    // Empty batch is 400; unauthenticated is 401.
    send_json_problem(
        &spec,
        fx.app.clone(),
        "POST",
        "/api/v1/books/move",
        Some(&fx.alice_cookie),
        &serde_json::json!({"book_uuids": [], "dest_collection": "dst", "mode": "transfer"}),
        StatusCode::BAD_REQUEST,
        "invalid_input",
    )
    .await;
    let body = serde_json::json!({"book_uuids": [fx.joiner_uuid], "dest_collection": "dst", "mode": "transfer"}).to_string();
    let (s, h, b) = send(
        fx.app,
        "POST",
        "/api/v1/books/move",
        None,
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_problem(&spec, &h, &b, s);
}
