//! Events contract test.

use axum::http::StatusCode;

use crate::contract_client::*;
use crate::contract_fixtures::*;
use crate::contract_spec::*;

#[tokio::test]
async fn events_contract() {
    let fx = fixture().await;
    let spec = served_spec(fx.app.clone()).await;
    // Unauthenticated is 401 problem+json (never an event stream).
    let (s, h, b) = get_with_cookie(fx.app.clone(), "/api/v1/events", None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let v = assert_problem(&spec, &h, &b, s);
    assert_eq!(v["title"], "unauthenticated");
    // Authenticated: text/event-stream. Trigger a real audited edit
    // first, then replay from the pre-edit outbox head.
    let before: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM outbox")
        .fetch_one(fx.db.pool())
        .await
        .unwrap();
    let body = serde_json::json!({"title": "Alice Zebra Replayed"}).to_string();
    let (s, _, _) = send(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/books/{}", fx.alice_book_uuid),
        Some(&fx.alice_cookie),
        None,
        Some(&body),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let text = read_sse(
        fx.app.clone(),
        Some(&fx.alice_cookie),
        Some(before),
        std::time::Duration::from_millis(2000),
    )
    .await;
    assert!(
        text.contains("book.metadata_edited"),
        "own event must stream: {text}"
    );
    assert!(text.contains(&fx.alice_book_uuid), "own uuid: {text}");
    assert!(
        !text.contains(&fx.bob_book_uuid),
        "other users' books never appear in the stream: {text}"
    );
}
