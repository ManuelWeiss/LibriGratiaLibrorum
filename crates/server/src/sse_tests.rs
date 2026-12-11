//! SSE stream tests (app suite).

use axum::http::StatusCode;

use crate::test_build::read_sse;
use crate::test_extra::outbox_max;
use crate::test_matrix::matrix_fixture;
use crate::test_support::*;

#[tokio::test]
async fn sse_delivers_own_and_suppresses_invisible() {
    let fx = matrix_fixture().await;
    let before = outbox_max(&fx.db).await;
    // Trigger a real edit (commits `book.metadata_edited` atomically).
    let body = serde_json::json!({"title": "Zebra After Edit"}).to_string();
    let (s, _, _) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{}", fx.alice_zebra_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(outbox_max(&fx.db).await > before);

    // The owner receives the event (replay from `before`).
    let (s, h, text) = read_sse(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        Some(before),
        std::time::Duration::from_millis(2000),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
    assert!(text.contains("book.metadata_edited"), "own event: {text}");
    assert!(text.contains(&fx.alice_zebra_uuid), "own uuid: {text}");

    // The other user must NOT receive it (invisible book event).
    let (s, _, text) = read_sse(
        fx.app.clone(),
        Some(&fx.bob_cookie),
        Some(before),
        std::time::Duration::from_millis(1500),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        !text.contains(&fx.alice_zebra_uuid),
        "invisible-book event must be suppressed: {text}"
    );
    assert!(
        !text.contains("book.metadata_edited"),
        "invisible-book event must be suppressed: {text}"
    );

    // Without `Last-Event-ID` only new events arrive: the prior edit
    // is not replayed (client resyncs via REST on first connect).
    let (s, _, text) = read_sse(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        None,
        std::time::Duration::from_millis(1000),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        !text.contains(&fx.alice_zebra_uuid),
        "resync semantics: no history without Last-Event-ID: {text}"
    );

    // Unauthenticated is 401 `problem+json`.
    let (s, h, b) = get_with_cookie(fx.app.clone(), "/api/v1/events", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(
        h.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["title"], "unauthenticated");
}
